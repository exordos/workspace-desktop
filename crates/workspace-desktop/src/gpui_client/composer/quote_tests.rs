//! Проверяет цитирование, вкладки и неизменяемый снимок очереди через рабочий разговор.

use gpui::point;
use workspace_core::{messenger::quote, storage::MessageBody};

use super::*;

#[path = "quote_tests/drag.rs"]
mod drag;

const SECOND: Uuid = Uuid::from_u128(2003);
const OTHER: Uuid = Uuid::from_u128(2004);
const STREAM: Uuid = Uuid::from_u128(1000);

/// Создаёт читаемую серверную строку того же разговора.
fn server_message(id: Uuid, body: &str, own: bool, seconds: &str) -> HistoryMessage {
    HistoryMessage {
        starred: None,
        read: None,
        id,
        stream_id: STREAM,
        topic_id: TOPIC,
        body: MessageBody::Markdown(body.into()),
        reactions: Vec::new(),
        metadata: HistoryMetadata {
            native_source: None,
            author_id: Some(Uuid::from_u128(if own { 900 } else { 901 })),
            created_at: HistoryTime::parse(&format!("2026-11-18T10:00:{seconds}Z")).unwrap(),
            updated_at: None,
        },
    }
}

/// Возвращает текст каждой серверной строки до действий пользователя.
fn history() -> Vec<HistoryMessage> {
    vec![
        server_message(MESSAGE, "Первый источник", false, "00"),
        server_message(SECOND, "abc", true, "01"),
    ]
}

/// Удерживает отправленный ответ в кадре до его появления в серверной странице.
#[gpui::test]
fn sent_reply_stays_visible_when_latest_page_lags_confirmation(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    choose(ui, MESSAGE, "history-reply-replace");
    paste(ui, "Проверка отправленного ответа");
    click(ui, "conversation-send");

    let request = next(&requests.save, "запись ответа");
    let scope = request.input.address.route.scope;
    assert_eq!(request.input.quote_sources[0].message_id, MESSAGE);
    let markdown = request.input.markdown.clone();
    let reply = OutboxEntry {
        snapshot: PreparedSend {
            canonical_id: Uuid::from_u128(3000),
            public_id: OTHER,
            stream_id: scope.stream_id,
            topic_id: TOPIC,
            body: workspace_core::storage::PreparedSendBody::Markdown(markdown.clone()),
        },
        status: DeliveryStatus::Sending,
    };
    let confirmed = server_message(OTHER, &markdown, true, "02");
    let next_id = Uuid::from_u128(3001);
    let next_send = OutboxEntry {
        snapshot: PreparedSend {
            canonical_id: Uuid::from_u128(3002),
            public_id: next_id,
            body: workspace_core::storage::PreparedSendBody::Markdown("Следующая отправка".into()),
            ..reply.snapshot.clone()
        },
        status: DeliveryStatus::Waiting,
    };
    saved(request, Some(OTHER), ui);
    publish(
        &requests,
        Load::Read(7),
        history(),
        vec![reply, next_send.clone()],
        ui,
    );
    assert!(ui.read(|app| view.read(app).viewport.y(OTHER).is_some()));

    changed(
        &view,
        ui,
        SyncChange::HistoryMessageCreated {
            scope,
            message_id: OTHER,
        },
    );
    publish_with_edges(
        &requests,
        Load::Read(7),
        history(),
        (vec![next_send.clone()], vec![confirmed.clone()]),
        (HistoryEdge::End, HistoryEdge::Unchecked),
        ui,
    );
    ui.read(|app| {
        let view = view.read(app);
        assert!(view.viewport.y(OTHER).is_some());
        assert!(
            view.viewport.y(next_id).is_some(),
            "Следующая отправка остаётся видимой"
        );
    });

    publish_with_edges(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        (vec![next_send.clone()], vec![confirmed.clone()]),
        (HistoryEdge::End, HistoryEdge::End),
        ui,
    );
    assert!(
        ui.read(|app| view.read(app).viewport.y(OTHER).is_some()),
        "Подтверждённый ответ исчез, пока серверная страница ещё отстаёт"
    );
    assert!(ui.debug_bounds("history-latest").is_some());
    click(ui, "history-latest");
    assert!(ui.read(|app| view.read(app).viewport.y(OTHER).is_some()));
    let mut messages = history();
    messages.push(confirmed);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        messages,
        vec![next_send],
        ui,
    );
    ui.read(|app| {
        let view = view.read(app);
        assert!(view.viewport.y(OTHER).is_some());
        assert!(view.viewport.y(next_id).is_some());
        assert_eq!(view.viewport.list().item_count(), 4);
        assert!(view.viewport.contains_confirmed(OTHER));
        assert!(
            view.viewport.sent.is_empty(),
            "Строка уже входит в окно истории"
        );
    });
}

/// Удерживает быструю отправку, если Core уже убрал её из очереди, а страница отстаёт.
#[gpui::test]
fn quick_reply_stays_visible_when_first_read_misses_outbox(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    choose(ui, MESSAGE, "history-reply-replace");
    paste(ui, "Быстрый ответ");
    click(ui, "conversation-send");

    let request = next(&requests.save, "быстрая запись ответа");
    let scope = request.input.address.route.scope;
    let markdown = request.input.markdown.clone();
    let confirmed = server_message(OTHER, &markdown, true, "02");
    saved(request, Some(OTHER), ui);

    // Быстрое подтверждение уже удалило запись из очереди к первому чтению.
    let read = next(&requests.history, "первое чтение после отправки");
    assert_eq!(read.input.1, Load::Read(7));
    assert_eq!(
        read.input.2.iter().filter(|id| **id == OTHER).count(),
        1,
        "UUID успешной отправки должен дойти до поиска подтверждённой строки один раз"
    );
    assert!(
        read.reply
            .send(ConversationReply {
                address: read.input.0,
                value: Ok(Some(Snapshot {
                    window: HistoryWindow {
                        id: 7,
                        scope,
                        older: HistoryEdge::End,
                        newer: HistoryEdge::Unchecked,
                        needs_refresh: false,
                        messages: history(),
                    },
                    outbox: Some(vec![]),
                    sent: vec![confirmed.clone()],
                    media_access: None,
                    first_unread: None,
                    unread_checked: true,
                })),
            })
            .is_ok()
    );
    ui.run_until_parked();
    let open = next(&requests.history, "обновление конца после подтверждения");
    assert_eq!(open.input.1, Load::Open(ChatEntry::Latest));
    assert_eq!(open.input.2.iter().filter(|id| **id == OTHER).count(), 1);
    assert!(
        open.reply
            .send(ConversationReply {
                address: open.input.0,
                value: Ok(Some(Snapshot {
                    window: HistoryWindow {
                        id: 7,
                        scope,
                        older: HistoryEdge::End,
                        newer: HistoryEdge::End,
                        needs_refresh: false,
                        messages: history(),
                    },
                    outbox: Some(vec![]),
                    sent: vec![confirmed],
                    media_access: None,
                    first_unread: None,
                    unread_checked: true,
                })),
            })
            .is_ok()
    );
    ui.run_until_parked();
    assert!(
        ui.read(|app| view.read(app).viewport.y(OTHER).is_some()),
        "Подтверждённый ответ остаётся видимым до обновления серверной страницы"
    );
    changed(
        &view,
        ui,
        SyncChange::HistoryMessageCreated {
            scope,
            message_id: OTHER,
        },
    );
    let mut messages = history();
    let confirmed = server_message(OTHER, &markdown, true, "02");
    messages.push(confirmed.clone());
    publish(&requests, Load::Read(7), messages.clone(), vec![], ui);
    changed(&view, ui, SyncChange::OutboxChanged { scope });
    let canonical = next(
        &requests.history,
        "чтение после появления канонической строки",
    );
    assert_eq!(canonical.input.1, Load::Read(7));
    assert!(!canonical.input.2.contains(&OTHER));
    assert!(
        canonical
            .reply
            .send(ConversationReply {
                address: canonical.input.0,
                value: Ok(Some(Snapshot {
                    window: HistoryWindow {
                        id: 7,
                        scope,
                        older: HistoryEdge::End,
                        newer: HistoryEdge::End,
                        needs_refresh: false,
                        messages,
                    },
                    outbox: Some(vec![]),
                    sent: vec![],
                    media_access: None,
                    first_unread: None,
                    unread_checked: true,
                })),
            })
            .is_ok()
    );
    ui.run_until_parked();
    ui.read(|app| {
        let view = view.read(app);
        assert!(view.viewport.y(OTHER).is_some());
        assert!(view.viewport.contains_confirmed(OTHER));
        assert_eq!(view.viewport.list().item_count(), 3);
        assert!(
            view.pending_confirmations.is_empty(),
            "Каноническая история снимает временное подтверждение"
        );
    });
}

/// Открывает реальное контекстное меню и выбирает способ добавления цитаты.
fn choose(ui: &mut VisualTestContext, id: Uuid, action: &'static str) {
    let body = ui
        .debug_bounds(match id {
            MESSAGE => "history-message-00000000-0000-0000-0000-0000000007d1",
            SECOND => "history-message-00000000-0000-0000-0000-0000000007d3",
            _ => panic!("Нет тестовой строки {id}"),
        })
        .expect("сообщение");
    let position = point(body.left() + body.size.width / 2., body.bottom() - px(5.));
    ui.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
    ui.run_until_parked();
    click(ui, action);
}

/// Проверяет меню по месту клика, даже если редактор ещё не подтвердил назначение.
#[gpui::test]
fn message_menu_copies_only_the_link_at_the_pointer(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    let text = "Слева https://example.test Справа";
    let mut messages = history();
    messages[0].body = MessageBody::Markdown(text.into());
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        messages,
        vec![],
        ui,
    );
    allow(&requests, Err(DestinationError::Unavailable), ui);

    let position = ui.update(|_, app| {
        let layout = view.read(app).viewport.tested_text_layout(MESSAGE).unwrap();
        let byte = text.find("example").unwrap();
        layout.position_for_index(byte).unwrap() + point(px(2.), px(6.))
    });
    ui.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-reply-replace").is_some());
    assert!(ui.debug_bounds("history-reply-add").is_none());
    assert!(ui.debug_bounds("history-select-message").is_some());
    assert!(ui.debug_bounds("history-delete-message").is_none());

    assert!(ui.debug_bounds("history-copy-link").is_some());
    click(ui, "history-copy-link");
    let copied = ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("https://example.test"));

    choose(ui, MESSAGE, "history-copy-message");
    let copied = ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(text));
}

/// Отвечает на отмеченные сообщения в порядке кликов и сохраняет исходный ввод.
#[gpui::test]
fn message_selection_reply_carries_draft_into_the_first_tab(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Текст до выбора");

    choose(ui, SECOND, "history-select-message");
    ui.update(|window, app| window.draw(app).clear());
    assert!(
        ui.debug_bounds("history-selection-checked-00000000-0000-0000-0000-0000000007d3-true")
            .is_some()
    );
    click(
        ui,
        "history-selection-checkbox-00000000-0000-0000-0000-0000000007d1",
    );
    ui.update(|window, app| window.draw(app).clear());
    let incoming = ui
        .debug_bounds("history-selection-checked-00000000-0000-0000-0000-0000000007d1-true")
        .expect("галочка входящего сообщения");
    let outgoing = ui
        .debug_bounds("history-selection-checked-00000000-0000-0000-0000-0000000007d3-true")
        .expect("галочка исходящего сообщения");
    assert_eq!(incoming.center().x, outgoing.center().x);
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [SECOND, MESSAGE]));
    assert!(ui.read(|app| view.read(app).history_and_editor_focus(app).1.is_none()));
    assert_ne!(
        ui.update(|window, app| view.read(app).keyboard_focus(window, app)),
        Some("редактор"),
    );
    click(ui, "history-selection-reply");
    ui.update(|window, app| window.draw(app).clear());

    assert!(!ui.read(|app| view.read(app).message_selection.is_active()));
    assert!(ui.debug_bounds("composer-reply-tab-1").is_some());
    assert_eq!(
        ui.update(|window, app| view.read(app).keyboard_focus(window, app)),
        Some("редактор")
    );
    assert!(draft(&view, ui).is_empty());
    click(ui, "composer-reply-tab-0");
    assert_eq!(draft(&view, ui), "Текст до выбора");
    click(ui, "conversation-send");

    let queued = next(&requests.save, "ответ на два сообщения");
    assert_eq!(
        queued.input.markdown,
        format!("[Вы](urn:quote:{SECOND})\n\nТекст до выбора\n\n[Участник](urn:quote:{MESSAGE})")
    );
    saved(queued, None, ui);
}

/// Пропускает недоступный ответ и пересылку, когда меню открыли клавиатурой.
#[gpui::test]
fn message_menu_keyboard_uses_an_enabled_item(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Err(DestinationError::Unavailable), ui);
    ui.update(|window, app| window.draw(app).clear());
    let row = ui
        .debug_bounds("history-message-00000000-0000-0000-0000-0000000007d1")
        .expect("серверная строка");
    ui.simulate_mouse_down(row.center(), MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::none());
    ui.simulate_keystrokes("shift-f10");
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-copy-message").is_some());
    assert!(ui.debug_bounds("history-copy-link").is_none());
    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-copy-message").is_none());
    let copied = ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("Первый источник"));
}

/// Открывает цитату из кнопки над пузырём и сохраняет текст текущего черновика.
#[gpui::test]
fn hover_reply_opens_the_live_conversation_composer(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Черновик ответа");

    let bubble = ui
        .debug_bounds("history-quick-bubble-00000000-0000-0000-0000-0000000007d1")
        .expect("пузырь с быстрым ответом");
    let reply = "history-reply-00000000-0000-0000-0000-0000000007d1";
    assert!(ui.debug_bounds(reply).is_none());
    ui.simulate_mouse_move(bubble.center(), None, Modifiers::none());
    ui.run_until_parked();
    click(ui, reply);
    assert!(ui.debug_bounds("composer-reply-preview").is_some());
    assert_eq!(draft(&view, ui), "Черновик ответа");
}

/// Меняет высоту уже видимых цитат в списке и над полем и сохраняет черновик ответа.
#[gpui::test]
fn full_quote_preference_reflows_history_and_composer(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    let text = format!(
        "{}\nВторая строка.\nПоследняя строка.",
        "длинная первая строка ".repeat(7)
    );
    let reply = format!("{}\n\nОтвет", quote::reference(MESSAGE, "Автор", None));
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        vec![
            server_message(MESSAGE, &text, false, "00"),
            server_message(SECOND, &reply, true, "01"),
        ],
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    choose(ui, MESSAGE, "history-reply-replace");
    paste(ui, "Черновик ответа");
    let quote_in_history = "history-quote-00000000-0000-0000-0000-0000000007d3-0";
    let height = |ui: &mut VisualTestContext, selector: &'static str| {
        ui.debug_bounds(selector).expect(selector).size.height
    };
    let compact_history = height(ui, quote_in_history);
    let compact_composer = height(ui, "composer-reply-preview");
    let owner = ui.read(|app| view.read(app).address().route.owner.clone());

    for full in [true, false] {
        ui.update(|_, app| {
            Preferences::select(app, Some(&owner));
            Preferences::update(app, |settings| settings.show_full_quote_text = full).unwrap();
            app.refresh_windows();
        });
        ui.run_until_parked();
        let history = height(ui, quote_in_history);
        let composer = height(ui, "composer-reply-preview");
        if full {
            assert!(history >= compact_history + px(40.));
            assert!(composer >= compact_composer + px(40.));
            ui.update(|_, app| view.update(app, |view, cx| view.refresh_outbox(cx)));
            ui.run_until_parked();
            publish(
                &requests,
                Load::Read(7),
                vec![
                    server_message(MESSAGE, "Короткая правка.", false, "00"),
                    server_message(SECOND, &reply, true, "01"),
                ],
                vec![],
                ui,
            );
            assert_eq!(height(ui, quote_in_history), compact_history);
        } else {
            assert_eq!(history, compact_history);
            assert_eq!(composer, compact_composer);
        }
        assert_eq!(draft(&view, ui), "Черновик ответа");
    }
}

/// Проверяет восстановление разных текстов, удаление соседней и общей кнопкой закрытия.
#[gpui::test]
fn reply_tabs_remove_individually_and_restore_normal_draft(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);

    paste(ui, "Первый черновик");
    choose(ui, MESSAGE, "history-reply-replace");
    assert_eq!(draft(&view, ui), "Первый черновик");
    assert!(ui.debug_bounds("composer-reply-preview").is_some());
    choose(ui, SECOND, "history-reply-add");
    assert!(draft(&view, ui).is_empty());
    paste(ui, "Второй черновик");
    click(ui, "composer-reply-tab-0");
    assert_eq!(draft(&view, ui), "Первый черновик");
    ui.update(|window, _| {
        window.focus_prev();
        window.focus_prev();
        window.focus_prev();
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "Второй черновик");
    assert_ne!(
        ui.update(|window, app| view.read(app).keyboard_focus(window, app)),
        Some("редактор")
    );
    assert!(requests.save.try_recv().is_err());
    ui.simulate_keystrokes("shift-left");
    ui.run_until_parked();
    click(ui, "conversation-send");
    let reordered = next(&requests.save, "снимок после перестановки");
    assert_eq!(
        reordered.input.markdown,
        format!(
            "[Вы](urn:quote:{SECOND})\n\nВторой черновик\n\n[Участник](urn:quote:{MESSAGE})\n\nПервый черновик"
        )
    );
    saved(reordered, None, ui);
    click(ui, "composer-reply-tab-1");
    click(ui, "composer-reply-remove-0");
    assert_eq!(draft(&view, ui), "Первый черновик");

    choose(ui, SECOND, "history-reply-add");
    paste(ui, "Последующая попытка");
    click(ui, "composer-reply-remove-1");
    assert_eq!(draft(&view, ui), "Первый черновик");
    choose(ui, SECOND, "history-reply-add");
    paste(ui, "Последний ответ");
    click(ui, "composer-reply-clear");
    assert_eq!(draft(&view, ui), "Первый черновик");

    choose(ui, SECOND, "history-reply-replace");
    assert_eq!(draft(&view, ui), "Первый черновик");
    paste(ui, "Ответ поверх обычного черновика");
    click(ui, "composer-reply-clear");
    assert_eq!(draft(&view, ui), "Ответ поверх обычного черновика");
    assert!(requests.save.try_recv().is_err());
}

/// Отправляет цитаты с конкретным фрагментом, сохраняет попытку при ошибке и при позднем успехе.
#[gpui::test]
fn reply_selection_serializes_immutable_payload_and_preserves_new_tabs(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Ответ А :smile:");
    choose(ui, MESSAGE, "history-reply-replace");

    ui.debug_bounds("history-reply-body-00000000-0000-0000-0000-0000000007d3")
        .expect("тело сообщения");
    let (from, to) = ui.update(|_, app| {
        let layout = view
            .read(app)
            .viewport
            .tested_text_layout(SECOND)
            .expect("разметка исходного тела");
        let first = layout.position_for_index(0).expect("начало текста");
        let after_second = layout.position_for_index(2).expect("граница после ab");
        (
            first + point(px(1.), px(6.)),
            after_second + point(px(1.), px(6.)),
        )
    });
    ui.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    ui.simulate_keystrokes("ctrl-l");
    ui.run_until_parked();
    assert!(ui.debug_bounds("composer-reply-tab-1").is_some());
    assert!(draft(&view, ui).is_empty());
    paste(ui, "Ответ Б :heart:");

    click(ui, "conversation-send");
    let first = next(&requests.save, "запись двух ответов");
    let expected = format!(
        "[Участник](urn:quote:{MESSAGE})\n\nОтвет А 😄\n\n[Вы](urn:quote:{SECOND}?text=ab)\n\nОтвет Б ❤️"
    );
    assert_eq!(first.input.markdown, expected);
    assert_eq!(first.input.quote_sources.len(), 2);
    assert_eq!(first.input.quote_sources[1].fragment.as_deref(), Some("ab"));
    assert!(
        first
            .reply
            .send(ConversationReply {
                address: first.input.address,
                value: QueueWriteOutcome::QuoteUnavailable(quote::SourceCheckError::Changed),
            })
            .is_ok()
    );
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "Ответ Б :heart:");
    assert!(ui.debug_bounds("conversation-send-explanation").is_some());

    click(ui, "conversation-send");
    let retry = next(&requests.save, "повтор с той же разметкой");
    assert_eq!(retry.input.markdown, expected);
    assert!(draft(&view, ui).is_empty());
    assert!(ui.read(|app| {
        !view
            .read(app)
            .tested_composer()
            .unwrap()
            .read(app)
            .has_reply_tabs()
    }));
    choose(ui, SECOND, "history-reply-replace");
    paste(ui, "Ответ Б (новая версия)");
    saved(retry, Some(OTHER), ui);
    assert_eq!(draft(&view, ui), "Ответ Б (новая версия)");
    let confirmed = server_message(OTHER, &expected, true, "02");
    let mut messages = history();
    messages.push(confirmed);
    publish(&requests, Load::Read(7), messages, vec![], ui);
    assert!(
        ui.debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d4-0")
            .is_some()
    );
    assert!(
        ui.debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d4-2")
            .is_some()
    );
    assert!(requests.save.try_recv().is_err());
}

/// Проверяет видимость всей пары вкладка и X в горизонтальном ряду.
fn assert_reply_tab_visible(ui: &mut VisualTestContext, tab: &'static str, remove: &'static str) {
    let bar = ui
        .debug_bounds("composer-reply-tabs")
        .expect("полоса вкладок");
    let tab = ui.debug_bounds(tab).expect("вкладка");
    let remove = ui.debug_bounds(remove).expect("удаление вкладки");
    assert!(
        tab.left() >= bar.left() - px(1.),
        "{tab:?} вне ряда {bar:?}"
    );
    assert!(
        remove.right() <= bar.right() + px(1.),
        "{remove:?} вне ряда {bar:?}"
    );
}

/// Оставляет видимой активную вкладку при сужении и раскрывает пару с фокусом по Tab.
#[gpui::test]
fn reply_tabs_reveal_focused_pair_after_resize(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    ui.simulate_resize(size(px(1040.), px(530.)));
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.heading.direct = true;
            view.heading.chat = Some("Очень длинное имя автора из проверенного каталога".into());
            cx.notify();
        })
    });
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    choose(ui, MESSAGE, "history-reply-replace");
    for _ in 1..4 {
        choose(ui, MESSAGE, "history-reply-add");
    }
    paste(ui, "Остаюсь в четвёртой вкладке");
    assert_reply_tab_visible(ui, "composer-reply-tab-3", "composer-reply-remove-3");
    ui.simulate_resize(size(px(310.), px(530.)));
    ui.run_until_parked();
    assert_reply_tab_visible(ui, "composer-reply-tab-3", "composer-reply-remove-3");

    ui.update(|window, _| {
        for _ in 0..9 {
            window.focus_prev();
        }
    });
    ui.run_until_parked();
    assert_reply_tab_visible(ui, "composer-reply-tab-0", "composer-reply-remove-0");

    ui.update(|window, _| {
        window.focus_next();
        window.focus_next();
    });
    ui.run_until_parked();
    assert_reply_tab_visible(ui, "composer-reply-tab-1", "composer-reply-remove-1");
    assert_eq!(draft(&view, ui), "Остаюсь в четвёртой вкладке");
    assert!(requests.save.try_recv().is_err());
}

/// Не оставляет старое выделение, которое перебивало бы Ctrl+L по другой строке.
#[gpui::test]
fn disappeared_selection_allows_shortcut_on_current_history_row(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        history(),
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    let body = ui
        .debug_bounds("history-reply-body-00000000-0000-0000-0000-0000000007d3")
        .unwrap();
    let from = point(body.left() + px(1.), body.center().y);
    let to = point(body.left() + body.size.width * 0.68, body.center().y);
    ui.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    // Меню остаётся открыто, пока рабочий снимок не перестанет содержать его строку.
    ui.simulate_mouse_down(body.center(), MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(body.center(), MouseButton::Right, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-reply-replace").is_some());
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            let address = view.address().clone();
            view.apply_sync(
                &address,
                SyncUpdate {
                    context: address.route.owner.clone(),
                    generation: address.generation,
                    change: SyncChange::HistoryMessageChanged { message_id: SECOND },
                },
                cx,
            );
        })
    });
    ui.run_until_parked();
    publish(
        &requests,
        Load::Read(7),
        vec![history().remove(0)],
        vec![],
        ui,
    );

    let visible = ui
        .debug_bounds("history-reply-body-00000000-0000-0000-0000-0000000007d1")
        .unwrap();
    ui.simulate_mouse_move(visible.center(), None, Modifiers::none());
    ui.simulate_keystrokes("ctrl-l");
    ui.run_until_parked();
    paste(ui, "Отвечаю на видимую строку");
    click(ui, "conversation-send");
    let queued = next(&requests.save, "новый ответ после удаления источника");
    assert_eq!(queued.input.quote_sources.len(), 1);
    assert_eq!(queued.input.quote_sources[0].message_id, MESSAGE);
    assert!(queued.input.quote_sources[0].fragment.is_none());
    saved(queued, None, ui);
}

/// Показывает цитату из другого клиента даже при отсутствии исходной строки в окне.
#[gpui::test]
fn incoming_quote_projects_only_recognized_references(cx: &mut TestAppContext) {
    let (_view, ui, requests) = start(cx);
    let link = quote::reference(OTHER, "Внешний автор", Some("Ф"));
    let literal = quote::reference(SECOND, "Автор", None);
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        vec![
            server_message(MESSAGE, &format!("```\n{literal}\n```"), false, "00"),
            server_message(SECOND, &format!("{link}\n\nОк"), true, "01"),
        ],
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    assert!(
        ui.debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d1-0")
            .is_none()
    );
    assert!(
        ui.debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d3-0")
            .is_some()
    );
    let heading = ui
        .debug_bounds("quote-frame-heading")
        .expect("автор цитаты");
    assert!(heading.size.width >= px(160.), "{heading:?}");
    ui.simulate_resize(size(px(270.), px(470.)));
    ui.run_until_parked();
    let quote = ui
        .debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d3-0")
        .unwrap();
    let heading = ui.debug_bounds("quote-frame-heading").unwrap();
    assert!(heading.size.width >= px(100.), "{heading:?}");
    assert!(
        quote.right() <= px(270.) && heading.right() <= quote.right(),
        "{quote:?} {heading:?}"
    );
}

/// Короткая цитата занимает всю ширину текста ответа и меняется вместе с окном.
#[gpui::test]
fn quote_fills_message_content_width(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    let link = quote::reference(OTHER, "Автор", Some("Да"));
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        vec![server_message(
            SECOND,
            &format!(
                "{link}\n\n{}",
                "Длинный текст ответа для проверки ширины. ".repeat(8)
            ),
            true,
            "01",
        )],
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    for width in [900., 500.] {
        ui.simulate_resize(size(px(width), px(600.)));
        ui.run_until_parked();
        let quote = ui
            .debug_bounds("history-quote-00000000-0000-0000-0000-0000000007d3-0")
            .unwrap();
        let content = ui
            .debug_bounds("history-quote-content-00000000-0000-0000-0000-0000000007d3")
            .unwrap();
        assert!(
            (quote.size.width - content.size.width).abs() <= px(1.),
            "{quote:?} {content:?}"
        );
        if width == 900. {
            assert!(quote.size.width > px(312.), "{quote:?}");
        }
    }
}
