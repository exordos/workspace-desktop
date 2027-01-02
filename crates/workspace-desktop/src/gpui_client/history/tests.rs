//! Проверяет действия в окне GPUI. Ответы истории приходят по управляемым каналам.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size};
use workspace_core::{
    bootstrap::ChatListStatus,
    context::{AccountId, OwnerContext, SessionGeneration},
    messenger::{
        catalog::{Chat, Topic},
        encryption::{EncryptionSession, GroupKey, MessageEncryption},
    },
    storage::{
        DeliveryStatus, HistoryMessage, HistoryMetadata, HistoryTime, KeyServicePayload,
        MessageBody, PreparedSend,
    },
};

use crate::{
    gpui_client::contracts::{ChatRoute, ConversationReply, NavigationRevision},
    platform::chat_keys::ProfileChatKeys,
};

use super::*;

impl Conversation {
    /// Считает строки с этим UUID после квитанции и повторного события создания.
    pub(in crate::gpui_client) fn tested_history_row_count(&self, id: Uuid) -> usize {
        self.viewport.tested_count_rows(id)
    }

    /// Даёт измерения рабочего списка для прогона перехода и ранней догрузки на HTTPS.
    pub(in crate::gpui_client) fn tested_older_distance(&self) -> (f32, f32) {
        (
            f32::from(self.viewport.distance_to_edge(HistoryDirection::Older)),
            f32::from(self.viewport.list().viewport_bounds().size.height),
        )
    }

    /// Возвращает верх пузыря относительно рабочего окна, включая положение самого списка.
    pub(in crate::gpui_client) fn tested_message_window_y(&self, id: Uuid) -> Option<gpui::Pixels> {
        self.viewport
            .y(id)
            .map(|y| self.viewport.list().viewport_bounds().top() + px(y))
    }

    /// Даёт границы области и пузыря вместе с координатой нужного фрагмента текста.
    pub(in crate::gpui_client) fn tested_history_geometry(
        &self,
        id: Uuid,
        byte: usize,
    ) -> Option<(
        gpui::Bounds<gpui::Pixels>,
        gpui::Bounds<gpui::Pixels>,
        gpui::Pixels,
    )> {
        Some((
            self.viewport.list().viewport_bounds(),
            self.viewport.tested_bounds(id)?,
            self.viewport.tested_text_y(id, byte)?,
        ))
    }

    /// Даёт границы области и пузыря, включая состояния с закрытым текстом.
    pub(in crate::gpui_client) fn tested_history_row_bounds(
        &self,
        id: Uuid,
    ) -> Option<(gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>)> {
        Some((
            self.viewport.list().viewport_bounds(),
            self.viewport.tested_bounds(id)?,
        ))
    }

    /// Считает вызовы Render контрольного обычного сообщения в рабочем Viewport.
    pub(in crate::gpui_client) fn tested_bubble_renders(
        &self,
        id: Uuid,
        cx: &App,
    ) -> Option<usize> {
        self.viewport.tested_bubble_renders(id, cx)
    }

    /// Проверяет повторное использование подготовки обычного тела после события сети.
    pub(in crate::gpui_client) fn tested_history_body_identity(&self, id: Uuid) -> Option<usize> {
        self.viewport.tested_body_identity(id)
    }

    /// Читает состояние защищённой строки после обработки события настоящим экраном.
    pub(in crate::gpui_client) fn tested_history_encryption_state(
        &self,
        id: Uuid,
    ) -> Option<&'static str> {
        self.viewport.tested_encryption_state(id)
    }

    /// Сверяет конверт подтверждённой строки после перечитывания правки.
    pub(in crate::gpui_client) fn tested_history_envelope(&self, id: Uuid, expected: &str) -> bool {
        let State::Ready(history) = &self.state else {
            return false;
        };
        history
            .messages
            .iter()
            .find(|row| row.id == id)
            .is_some_and(|row| {
                matches!(
                    &row.body, MessageBody::Encrypted { ciphertext, .. } if ciphertext == expected
                )
            })
    }

    /// Находит начало визуальной строки, в которую попал указанный байт.
    pub(in crate::gpui_client) fn tested_history_line_start(
        &self,
        id: Uuid,
        byte: usize,
    ) -> Option<usize> {
        let layout = self.viewport.tested_text_layout(id)?;
        let y = layout.position_for_index(byte)?.y + px(1.);
        let left = layout.bounds().left() - px(1.);
        Some(
            layout
                .index_for_position(gpui::point(left, y))
                .unwrap_or_else(|index| index),
        )
    }

    /// Сверяет применение страницы вместе с её границей после полного ответа Core.
    pub(in crate::gpui_client) fn tested_older_page(&self) -> Option<(usize, HistoryEdge)> {
        let State::Ready(window) = &self.state else {
            return None;
        };
        Some((window.messages.len(), window.older.clone()))
    }

    /// Возвращает фото шапки и видимой истории для общей приёмки аватаров.
    pub(in crate::gpui_client) fn tested_chat_avatars(
        &self,
        author: Uuid,
        app: &App,
    ) -> (Option<gpui::ImageId>, Option<gpui::ImageId>) {
        let image_id = |source| match source {
            Some(gpui::ImageSource::Render(image)) => Some(image.id),
            _ => None,
        };
        (
            image_id(
                self.heading
                    .direct_peer_id
                    .and_then(|peer| self.heading_avatars.image(peer, app)),
            ),
            image_id(self.history_avatars.image(author, app)),
        )
    }
}

/// Хранит неотвеченный запрос, чтобы проверить клики до и после ответа.
struct Request {
    address: ConversationAddress,     // Адрес на момент запроса.
    load: Load,                       // Что экран просит загрузить.
    cache: oneshot::Sender<Snapshot>, // Канал раннего снимка из SQLite.
    response: oneshot::Sender<ConversationReply<LoadResult>>, // Канал последнего результата.
}

impl Request {
    /// Возвращает ответ с исходным адресом запроса.
    fn finish(self, value: LoadResult) {
        self.response
            .send(ConversationReply {
                address: self.address,
                value,
            })
            .unwrap_or_else(|_| panic!("Экран перестал ждать {:?}", self.load));
    }
}

/// Создаёт постоянный адрес тестового личного чата.
fn address(entry: ChatEntry) -> ConversationAddress {
    ConversationAddress {
        route: ChatRoute {
            owner: OwnerContext {
                account_id: AccountId("test-a".into()),
                server: "https://workspace.test".into(),
                organization_id: "org".into(),
                project_id: "project".into(),
                user_id: Uuid::from_u128(900).to_string(),
            },
            scope: HistoryScope {
                stream_id: Uuid::from_u128(1000),
                topic_id: None,
            },
            entry,
        },
        generation: SessionGeneration(1),
        revision: NavigationRevision(3),
    }
}

/// Создаёт несколько строк разной высоты в заданной области истории.
fn window(
    scope: HistoryScope,
    ids: std::ops::Range<u128>,
    older: HistoryEdge,
    newer: HistoryEdge,
) -> HistoryWindow {
    HistoryWindow {
        id: 41,
        scope,
        older,
        newer,
        needs_refresh: false,
        messages: ids
            .map(|id| HistoryMessage {
                id: Uuid::from_u128(id),
                stream_id: scope.stream_id,
                topic_id: Uuid::from_u128(1001),
                starred: None,
                reactions: Vec::new(),
                read: None,
                body: MessageBody::Markdown(format!(
                    "Сообщение {id}{}",
                    "\nСинтетическая строка".repeat((id % 3) as usize)
                )),
                metadata: HistoryMetadata {
                    author_id: Some(Uuid::from_u128(910)),
                    created_at: HistoryTime::parse("2026-11-17T07:10:30Z").unwrap(),
                    updated_at: None,
                    native_source: Some(true),
                },
            })
            .collect(),
    }
}

/// Возвращает окно, допускающее подгрузку в обоих направлениях.
fn reading(address: &ConversationAddress, ids: std::ops::Range<u128>) -> HistoryWindow {
    window(
        address.route.scope,
        ids,
        HistoryEdge::More("older".into()),
        HistoryEdge::More("newer".into()),
    )
}

/// Запускает тот же экран с источником, из которого тест может выдавать снимки по одному.
fn scenario<'a>(
    cx: &'a mut TestAppContext,
    address: &ConversationAddress,
) -> (
    Entity<Conversation>,
    &'a mut VisualTestContext,
    mpsc::Receiver<Request>,
) {
    let (changes, requests) = mpsc::channel();
    let source: Source = Arc::new(move |address, load, _, _, cache| {
        let (response, ready) = oneshot::channel();
        changes
            .send(Request {
                address,
                load,
                cache,
                response,
            })
            .expect("приёмник запросов жив");
        Box::pin(async move {
            ready
                .await
                .unwrap_or_else(|_| panic!("Тест потерял ответ {load:?}"))
        })
    });
    let address = address.clone();
    let (view, ui) =
        cx.add_window_view(|_, cx| Conversation::with_source(address, source, None, None, cx));
    ui.simulate_resize(size(px(630.), px(400.)));
    ui.run_until_parked();
    (view, ui, requests)
}

/// Возвращает подготовленный приложением запрос, указывая ожидаемое действие при ошибке.
fn request(requests: &mpsc::Receiver<Request>, expected: Load) -> Request {
    let request = requests
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_else(|_| panic!("Экран не отправил {expected:?}"));
    assert_eq!(request.load, expected);
    request
}

/// Возвращает успешный ответ и даёт GPUI отрисовать принятый снимок.
fn answer(request: Request, window: HistoryWindow, ui: &mut VisualTestContext) {
    request.finish(Ok(Some(Snapshot {
        sent: Vec::new(),
        first_unread: None,
        unread_checked: false,
        media_access: None,
        window,
        outbox: Some(Vec::new()),
    })));
    ui.run_until_parked();
}

/// Готовит синтетический шифротекст для первой отрисовки раскрытого бабла.
fn opened_encrypted_body(
    address: &ConversationAddress,
) -> (
    Arc<MessageEncryption>,
    super::encryption::EncryptedPresentation,
) {
    let engine = Arc::new(MessageEncryption::new(Arc::new(
        ProfileChatKeys::temporary(),
    )));
    let activation = engine
        .select_session(Some(EncryptionSession {
            owner: address.route.owner.clone(),
            generation: address.generation,
            device_id: Uuid::from_u128(42),
        }))
        .unwrap();
    let stream = "10000000-0000-4000-8000-000000000005".parse().unwrap();
    let key = "10000000-0000-4000-8000-000000000080".parse().unwrap();
    let envelope = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM1BE3iAOkrgJ3KRf/RmAQZdeFqucTcLZYqkvZLUm+5hT2YqTPupmbNHVCmw77C/ZSMcN1WTelv3nhrIi1blpcecnNKAV8=";
    engine
        .save_key(&activation, stream, key, &GroupKey::from_bytes([7; 32]))
        .unwrap();
    let access = engine
        .accept(
            engine
                .prepare(&activation, stream, key)
                .unwrap()
                .decrypt(envelope),
        )
        .unwrap();
    (
        engine,
        super::encryption::EncryptedPresentation::Ready(Arc::new(access)),
    )
}

/// Показывает разделитель при обычном входе и сохраняет положение строки после подтверждения.
#[gpui::test]
fn confirmed_read_separator_moves_without_scrolling_the_message(cx: &mut TestAppContext) {
    const MARKER: &str = "history-unread-00000000-0000-0000-0000-00000000001e";
    const NEXT_MARKER: &str = "history-unread-00000000-0000-0000-0000-00000000001f";
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut snapshot = window(
        address.route.scope,
        1..95,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let first = Uuid::from_u128(30);
    for row in &mut snapshot.messages {
        row.read = Some(row.id < first);
    }
    let id = snapshot.id;
    request(&requests, Load::Open(ChatEntry::Latest)).finish(Ok(Some(Snapshot {
        sent: Vec::new(),
        first_unread: Some(first),
        unread_checked: true,
        media_access: None,
        window: snapshot.clone(),
        outbox: None,
    })));
    ui.run_until_parked();

    let marker_y = ui.debug_bounds(MARKER).expect("Виден разделитель").top();
    let y = ui.read(|app| {
        view.read(app)
            .tested_message_window_y(first)
            .expect("Видно первое непрочитанное")
    });
    assert!(marker_y < y);
    assert!(ui.read(|app| !view.read(app).viewport.at_tail()));

    ui.update(|_, app| view.update(app, |view, cx| view.refresh_outbox(cx)));
    ui.run_until_parked();
    snapshot
        .messages
        .iter_mut()
        .find(|row| row.id == first)
        .unwrap()
        .read = Some(true);
    answer(request(&requests, Load::Read(id)), snapshot, ui);

    let settled_y = ui.read(|app| view.read(app).tested_message_window_y(first).unwrap());
    assert!((settled_y - y).abs() <= px(1.));
    // GPUI хранит координаты старых отладочных селекторов после удаления элемента.
    assert_eq!(
        ui.read(|app| view.read(app).viewport.tested_unread_markers()),
        [Uuid::from_u128(31)],
    );
    let next_marker_y = ui
        .debug_bounds(NEXT_MARKER)
        .expect("Виден новый разделитель")
        .top();
    assert!(next_marker_y > settled_y);
}

/// Удерживает запрос отметок после сетевого сбоя и повторяет его после готовности Sync.
#[gpui::test]
fn temporary_read_revalidation_waits_for_a_new_sync_signal(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let snapshot = window(
        address.route.scope,
        1..8,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let expected = Load::RevalidateRead(snapshot.id, Some(snapshot.scope));
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        snapshot.clone(),
        ui,
    );

    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryReadRevalidate {
            scope: Some(address.route.scope),
        },
    );
    request(&requests, expected).finish(Err(Failure::Unavailable));
    ui.run_until_parked();
    assert!(requests.try_recv().is_err(), "Сверка не повторяется сама");
    assert!(ui.read(|app| view.read(app).has_access()));

    sync(&view, ui, &address, SyncChange::ActivityChanged);
    assert!(
        requests.try_recv().is_err(),
        "Активность не означает готовность связи"
    );
    sync(&view, ui, &address, SyncChange::MessengerSourceReady);
    answer(request(&requests, expected), snapshot, ui);
}

/// По явному переходу загружает хвост, хотя обычный вход показал далёкое непрочитанное.
#[gpui::test]
fn latest_button_opens_tail_after_first_unread(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut snapshot = window(
        address.route.scope,
        1..95,
        HistoryEdge::End,
        HistoryEdge::More("newer".into()),
    );
    let first = Uuid::from_u128(30);
    for row in &mut snapshot.messages {
        row.read = Some(row.id < first);
    }
    request(&requests, Load::Open(ChatEntry::Latest)).finish(Ok(Some(Snapshot {
        sent: Vec::new(),
        first_unread: Some(first),
        unread_checked: true,
        media_access: None,
        window: snapshot,
        outbox: None,
    })));
    ui.run_until_parked();
    assert_eq!(
        ui.read(|app| view.read(app).opening_load()),
        Load::OpenUnread
    );
    let last = Uuid::from_u128(199);
    click(ui, "history-latest");
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            106..200,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    assert!(ui.read(|app| {
        let view = view.read(app);
        view.viewport.at_tail() && view.viewport.has_visible_message(last)
    }));
}

/// Нажимает видимую кнопку истории.
fn click(ui: &mut VisualTestContext, selector: &'static str) {
    let center = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Кнопка {selector} отсутствует"))
        .center();
    ui.simulate_click(center, Modifiers::none());
    ui.run_until_parked();
}

/// Выбирает сообщения из меню, по тексту и по галочке, сохраняя действия внутри текста.
#[gpui::test]
fn message_selection_handles_click_drag_and_links(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let first = Uuid::from_u128(10);
    let second = Uuid::from_u128(11);
    let first_checked = "history-selection-checked-00000000-0000-0000-0000-00000000000a-true";
    let second_unchecked = "history-selection-checked-00000000-0000-0000-0000-00000000000b-false";
    let mut snapshot = window(
        address.route.scope,
        10..12,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let source = "Содержимое перед ссылкой https://example.test и после неё";
    snapshot.messages[1].body = MessageBody::Markdown(source.into());
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        snapshot,
        ui,
    );

    let select_first = |ui: &mut VisualTestContext| {
        let bubble = ui
            .debug_bounds("history-message-00000000-0000-0000-0000-00000000000a")
            .unwrap();
        let menu_anchor = point(bubble.center().x, bubble.bottom() - px(5.));
        ui.simulate_mouse_down(menu_anchor, MouseButton::Right, Modifiers::none());
        ui.simulate_mouse_up(menu_anchor, MouseButton::Right, Modifiers::none());
        ui.run_until_parked();
        click(ui, "history-select-message");
    };
    select_first(ui);
    assert!(ui.debug_bounds("history-selection-bar").is_some());
    let marked = ui.debug_bounds(first_checked).unwrap();
    let empty = ui.debug_bounds(second_unchecked).unwrap();
    assert_eq!(marked.size, size(px(20.), px(20.)));
    assert_eq!(empty.size, marked.size);
    assert_eq!(empty.center().x, marked.center().x);
    let (viewport, body) = ui.read(|app| {
        let view = view.read(app);
        view.tested_history_row_bounds(second).unwrap()
    });
    let row = ui
        .debug_bounds("history-selection-row-00000000-0000-0000-0000-00000000000b")
        .unwrap();
    assert_eq!(row.left(), viewport.left());
    assert_eq!(row.right(), viewport.right());
    assert!(row.left() < body.left() && row.right() > body.right());
    let edge = point(row.right() - px(2.), row.center().y);
    ui.simulate_mouse_move(edge, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first]));
    ui.simulate_click(edge, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first, second]));
    ui.simulate_click(edge, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first]));
    assert_eq!(
        ui.debug_bounds("history-selection-forward")
            .unwrap()
            .size
            .height,
        px(40.)
    );

    let text_position = |ui: &VisualTestContext, offset| {
        ui.read(|app| {
            let layout = view.read(app).viewport.tested_text_layout(second).unwrap();
            layout.position_for_index(offset).unwrap() + point(px(2.), px(6.))
        })
    };
    let link = text_position(ui, source.find("example").unwrap());
    ui.simulate_click(link, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first]));

    let start = text_position(ui, 0);
    let end = text_position(ui, source.find(" перед").unwrap());
    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first]));

    ui.simulate_click(start, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first, second]));
    let checkbox = ui
        .debug_bounds("history-selection-checkbox-00000000-0000-0000-0000-00000000000a")
        .unwrap();
    ui.simulate_click(checkbox.center(), Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [second]));

    // Удаление последней выбранной строки убирает всю панель и возвращает фокус с галочки.
    assert!(!ui.update(|window, app| view.read(app).history_focus.is_focused(window)));
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageChanged { message_id: second },
    );
    answer(
        request(&requests, Load::Read(41)),
        window(
            address.route.scope,
            10..11,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    assert!(!ui.read(|app| view.read(app).message_selection.is_active()));
    ui.update(|window, app| window.draw(app).clear());
    assert!(ui.update(|window, app| view.read(app).history_focus.is_focused(window)));

    select_first(ui);
    let old_revision = ui.read(|app| view.read(app).message_selection_revision());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    ui.update(|window, app| {
        assert!(
            !view.read(app).message_selection.is_active(),
            "Escape должен снять выбор"
        );
        window.draw(app).clear();
    });
    assert!(ui.update(|window, app| view.read(app).history_focus.is_focused(window)));

    // Поздний результат пересылки относится к прежнему выбору даже при том же UUID.
    select_first(ui);
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.finish_message_selection(old_revision, cx)
        });
    });
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_message_selection_ids() == [first]));
}

/// Нажатие по моменту открывает локальный календарь и часы в режиме просмотра.
#[gpui::test]
fn references_open_shared_time_from_the_visible_history(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut snapshot = window(
        address.route.scope,
        10..12,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let rows = [snapshot.messages[0].id, snapshot.messages[1].id];
    let value = "2026-10-13T10:02:00Z";
    snapshot.messages[0].body = MessageBody::Markdown(format!("До urn:time:{value} после"));
    snapshot.messages[1].body =
        MessageBody::Markdown("До urn:time:2026-10-13T10:02:00.123Z после".into());
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        snapshot,
        ui,
    );
    let local =
        crate::platform::message_time::local_datetime_for_time(&HistoryTime::parse(value).unwrap())
            .expect("Момент доступен в локальном поясе");
    let local_day = match chrono::Datelike::day(&local) {
        12 => "date-picker-day-2026-10-12",
        13 => "date-picker-day-2026-10-13",
        14 => "date-picker-day-2026-10-14",
        _ => panic!("Неожиданная локальная дата {local}"),
    };
    for (id, seconds) in rows.into_iter().zip([false, true]) {
        let position = ui.read(|cx| {
            view.read(cx)
                .viewport
                .tested_text_layout(id)
                .expect("Отрисована строка ссылки")
                .position_for_index("До ".len())
                .expect("Отображена локальная подпись времени")
        }) + gpui::point(if seconds { px(25.) } else { px(4.) }, px(4.));
        ui.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position,
            ..Default::default()
        });
        ui.run_until_parked();
        ui.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position,
            ..Default::default()
        });
        ui.run_until_parked();

        let panel = ui
            .debug_bounds("history-reference-time-panel")
            .expect("Открылась панель времени");
        assert!(ui.debug_bounds("date-picker-grid").is_some());
        assert!(ui.debug_bounds("date-picker-previous").is_some());
        assert!(ui.debug_bounds("time-picker-clock").is_some());
        assert_eq!(ui.debug_bounds("time-picker-second").is_some(), seconds);
        let selected = ui.debug_bounds("date-picker-selected-day").unwrap();
        assert!(
            ui.debug_bounds(local_day)
                .unwrap()
                .contains(&selected.center())
        );
        let focus = ui.update(|window, cx| window.focused(cx));
        click(ui, "date-picker-day-2026-10-10");
        assert_eq!(ui.debug_bounds("date-picker-selected-day"), Some(selected));
        assert_eq!(ui.update(|window, cx| window.focused(cx)), focus);
        click(ui, "date-picker-next");
        ui.run_until_parked();
        assert!(ui.debug_bounds("date-picker-day-2026-11-15").is_some());
        click(ui, "date-picker-previous");
        ui.run_until_parked();
        assert!(ui.debug_bounds(local_day).is_some());
        assert!(ui.debug_bounds("date-picker-selected-day").is_some());
        let dismissal = if seconds {
            ui.simulate_keystrokes("escape");
            "Escape"
        } else {
            let width = ui.update(|window, _| window.viewport_size().width);
            let x = if panel.left() > px(1.) {
                px(1.)
            } else {
                width - px(1.)
            };
            ui.simulate_click(gpui::point(x, panel.center().y), Modifiers::none());
            "Клик вне панели"
        };
        ui.run_until_parked();
        assert!(
            ui.read(|cx| view.read(cx).time_reference.is_none()),
            "{dismissal} должен закрыть календарь"
        );
        ui.update(|window, app| {
            window.draw(app).clear();
            assert!(view.read(app).history_focus.is_focused(window));
        });
    }
}

/// Открывает календарь из отправленного текста, пока сервер ещё не подтвердил сообщение.
#[gpui::test]
fn queued_time_opens_the_shared_calendar(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let id = Uuid::from_u128(600);
    let outgoing = OutboxEntry {
        snapshot: PreparedSend {
            canonical_id: Uuid::from_u128(601),
            public_id: id,
            stream_id: address.route.scope.stream_id,
            topic_id: Uuid::from_u128(1001),
            body: workspace_core::storage::PreparedSendBody::Markdown(
                "urn:time:2026-10-13T10:02:00Z".into(),
            ),
        },
        status: DeliveryStatus::Waiting,
    };
    request(&requests, Load::Open(ChatEntry::Latest)).finish(Ok(Some(Snapshot {
        sent: Vec::new(),
        first_unread: None,
        unread_checked: false,
        media_access: None,
        window: window(
            address.route.scope,
            10..12,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        outbox: Some(vec![outgoing]),
    })));
    ui.run_until_parked();
    let position = ui.read(|cx| {
        view.read(cx)
            .viewport
            .tested_text_layout(id)
            .unwrap()
            .position_for_index(0)
            .unwrap()
    }) + gpui::point(px(25.), px(4.));
    ui.simulate_click(position, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-reference-time-panel").is_some());
    assert!(ui.debug_bounds("date-time-picker").is_some());
    let date = crate::platform::message_time::local_datetime_for_time(
        &HistoryTime::parse("2026-10-13T10:02:00Z").unwrap(),
    )
    .unwrap()
    .date();
    let local_day = match chrono::Datelike::day(&date) {
        12 => "date-picker-day-2026-10-12",
        13 => "date-picker-day-2026-10-13",
        14 => "date-picker-day-2026-10-14",
        _ => panic!("Неожиданная локальная дата {date}"),
    };
    let selected = ui.debug_bounds("date-picker-selected-day").unwrap();
    assert!(
        ui.debug_bounds(local_day)
            .unwrap()
            .contains(&selected.center())
    );
    assert!(ui.debug_bounds("time-picker-clock").is_some());
    click(ui, "date-picker-next");
    ui.run_until_parked();
    assert!(ui.debug_bounds("date-picker-day-2026-11-15").is_some());
    click(ui, "date-picker-previous");
    ui.run_until_parked();
    assert!(ui.debug_bounds(local_day).is_some());
}

/// Прокручивает сам список, чтобы его рабочий обработчик мог запросить страницу.
fn scroll_history(ui: &mut VisualTestContext, delta: f32) {
    let position = ui
        .debug_bounds("conversation-history-focus")
        .expect("История видна")
        .center();
    ui.simulate_event(gpui::ScrollWheelEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta))),
        ..Default::default()
    });
    ui.run_until_parked();
}

/// Передаёт событие Sync как оболочка с точным адресом открытого экрана.
fn sync(
    view: &Entity<Conversation>,
    ui: &mut VisualTestContext,
    address: &ConversationAddress,
    change: SyncChange,
) {
    let update = SyncUpdate {
        context: address.route.owner.clone(),
        generation: address.generation,
        change,
    };
    ui.update(|_, cx| view.update(cx, |view, cx| view.apply_sync(address, update, cx)));
    ui.run_until_parked();
}

/// Оставляет звезду при запоздалом чтении и скрывает ошибку команды из предыдущего входа.
#[gpui::test]
fn message_star_ignores_stale_snapshot_and_previous_session_reply(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let id = Uuid::from_u128(52);
    let (view, ui, requests) = scenario(cx, &address);
    let mut snapshot = window(
        address.route.scope,
        52..53,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    snapshot.messages[0].starred = Some(false);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        snapshot.clone(),
        ui,
    );
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageReactionsChanged { message_id: id },
    );
    let late = request(&requests, Load::Read(snapshot.id));
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageStarChanged {
            message_id: id,
            starred: true,
        },
    );
    assert!(ui.debug_bounds("history-message-star").is_some());
    answer(late, snapshot, ui);
    assert!(ui.debug_bounds("history-message-star").is_some());

    let mut previous_account = address.clone();
    previous_account.route.owner.account_id = AccountId("test-b".into());
    let mut previous_generation = address.clone();
    previous_generation.generation = SessionGeneration(0);
    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.message_stars.begin(id);
            for stale in [previous_account, previous_generation] {
                view.finish_message_star(
                    id,
                    ConversationReply {
                        address: stale,
                        value: false,
                    },
                    cx,
                );
            }
        });
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-star-error").is_none());
    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.finish_message_star(
                id,
                ConversationReply {
                    address,
                    value: false,
                },
                cx,
            );
        });
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-star-error").is_some());
}

/// Проверяет, что UUID собеседника берётся из каталога правильного входа и маршрута.
#[gpui::test]
fn heading_uses_direct_peer_from_current_catalog(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let peer = Uuid::from_u128(910);
    let mut catalog = ChatList {
        generation: address.generation,
        chats: Some(Arc::from([Chat {
            id: address.route.scope.stream_id,
            name: "Собеседник".into(),
            direct: true,
            topics: Vec::new(),
            metadata: workspace_core::messenger::catalog::ChatMetadata {
                direct_peer_id: Some(peer),
                ..Default::default()
            },
        }])),
        status: ChatListStatus::Ready,
    };
    let session = AccountSession {
        owner: address.route.owner.clone(),
        generation: address.generation,
    };
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            0..0,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    let mut other = session.clone();
    other.owner.account_id = AccountId("other".into());
    for (current, expected) in [(&other, None), (&session, Some(peer))] {
        ui.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.set_catalog(Some(current), Some(&catalog), cx)
            })
        });
        assert_eq!(
            ui.read(|app| view.read(app).heading.direct_peer_id),
            expected
        );
    }
    ui.run_until_parked();
    assert_eq!(
        ui.debug_bounds("conversation-heading-avatar")
            .unwrap()
            .size
            .width,
        px(40.)
    );

    catalog.generation.0 += 1;
    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_catalog(Some(&session), Some(&catalog), cx)
        })
    });
    assert!(ui.read(|app| view.read(app).heading.direct_peer_id.is_none()));
}

/// Проверяет выбор UUID по реально видимым входящим группам при первом кадре и переносе опоры.
#[gpui::test]
fn visible_history_selects_only_incoming_group_avatars(cx: &mut TestAppContext) {
    let first = Uuid::from_u128(40);
    let address = address(ChatEntry::Around(first));
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..80,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for (index, message) in page.messages.iter_mut().enumerate() {
        message.metadata.author_id = Some(Uuid::from_u128(1001 + index as u128));
    }
    let group_author = Uuid::from_u128(1041);
    let current_user: Uuid = address.route.owner.user_id.parse().unwrap();
    page.messages[39].metadata.author_id = Some(group_author);
    page.messages[41].metadata.author_id = Some(current_user);
    page.messages[42].metadata.author_id = None;
    answer(
        request(&requests, Load::Open(ChatEntry::Around(first))),
        page,
        ui,
    );
    let visible = ui.read(|app| view.read(app).viewport.tested_visible_avatars());
    assert!(
        visible.contains(&group_author),
        "Последняя строка входящей группы видна"
    );
    for hidden in [Uuid::from_u128(1001), Uuid::from_u128(1079), current_user] {
        assert!(
            !visible.contains(&hidden),
            "Аватар {hidden} вне видимых входящих групп"
        );
    }

    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.viewport.list().scroll_to(gpui::ListOffset {
                item_ix: 66,
                offset_in_item: px(0.),
            });
            cx.notify();
        })
    });
    ui.run_until_parked();
    let scrolled = ui.read(|app| view.read(app).viewport.tested_visible_avatars());
    assert!(scrolled.contains(&Uuid::from_u128(1067)));
    assert!(!scrolled.contains(&group_author));
}

/// Длинная группа сохраняет один аватар на краю окна и возвращает его к последнему баблу.
#[gpui::test]
fn long_group_avatar_follows_visible_bottom(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Around(Uuid::from_u128(40)));
    let (view, ui, requests) = scenario(cx, &address);
    let page = window(
        address.route.scope,
        1..80,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    answer(
        request(
            &requests,
            Load::Open(ChatEntry::Around(Uuid::from_u128(40))),
        ),
        page,
        ui,
    );
    ui.run_until_parked();

    let avatars = (1..80)
        .filter_map(|id| {
            let selector = format!("history-avatar-{}", Uuid::from_u128(id));
            ui.debug_bounds(Box::leak(selector.into_boxed_str()))
                .map(|bounds| (id, bounds))
        })
        .collect::<Vec<_>>();
    assert_eq!(avatars.len(), 1, "Видимая группа показывает один аватар");
    let viewport = ui.read(|app| view.read(app).viewport.list().viewport_bounds());
    assert_eq!(avatars[0].1.bottom(), viewport.bottom() - px(12.));
    assert!(
        ui.read(|app| view.read(app).viewport.tested_visible_avatars())
            .contains(&Uuid::from_u128(910))
    );

    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.viewport.list().scroll_to(gpui::ListOffset {
                item_ix: 78,
                offset_in_item: px(0.),
            });
            cx.notify();
        })
    });
    ui.run_until_parked();
    let last = Uuid::from_u128(79);
    let avatar = ui
        .debug_bounds("history-avatar-00000000-0000-0000-0000-00000000004f")
        .expect("Аватар у конца группы");
    let row = ui
        .read(|app| view.read(app).viewport.tested_bounds(last))
        .unwrap();
    assert_eq!(avatar.bottom(), row.bottom());
}

/// Две строки меняют размер, а опора между ними удерживается уже в первом кадре.
#[gpui::test]
fn encrypted_history_keeps_reading_anchor_in_the_first_frame(cx: &mut TestAppContext) {
    let anchor = Uuid::from_u128(52);
    let prior = Uuid::from_u128(51);
    let later = Uuid::from_u128(54);
    let address = address(ChatEntry::Around(anchor));
    let (_engine, readable) = opened_encrypted_body(&address);
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        42..90,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for row in &mut page.messages {
        if [prior, later].contains(&row.id) {
            row.body = MessageBody::Encrypted {
                key_id: Uuid::from_u128(9),
                ciphertext: "test".into(),
            };
        }
    }
    answer(
        request(&requests, Load::Open(ChatEntry::Around(anchor))),
        page,
        ui,
    );
    let geometry = |app: &App| {
        let view = view.read(app);
        (
            view.tested_message_window_y(anchor).unwrap(),
            view.tested_history_row_bounds(later).unwrap().1.size.height,
        )
    };
    let (y, height) = ui.read(geometry);
    let (new_y, new_height) = ui.update(|window, app| {
        view.update(app, |view, cx| {
            assert!(
                view.viewport
                    .apply_encryption([(prior, readable.clone()), (later, readable),])
            );
            cx.notify();
        });
        window.draw(app).clear();
        geometry(app)
    });
    assert_eq!(y, new_y);
    assert_ne!(new_height, height);
}

/// Держит компактный недоступный текст и время в общей оболочке, отдельно от автора.
#[gpui::test]
fn encrypted_placeholder_keeps_inline_metadata_and_external_author(cx: &mut TestAppContext) {
    let id = Uuid::from_u128(52);
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    ui.simulate_resize(size(px(1000.), px(400.)));
    let mut page = window(
        address.route.scope,
        52..53,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    page.messages[0].body = MessageBody::Encrypted {
        key_id: Uuid::from_u128(9),
        ciphertext: "test".into(),
    };
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let skeleton = ui
        .debug_bounds("history-encrypted-skeleton-00000000-0000-0000-0000-000000000034")
        .unwrap();
    let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
    let author = ui.debug_bounds("message-bubble-external-author").unwrap();
    let metadata = ui.debug_bounds("message-meta").unwrap();
    assert_eq!(skeleton.size.height, px(36.));
    assert!(author.bottom() <= bubble.top());
    assert!(metadata.bottom() <= bubble.bottom());
    assert!(metadata.bottom() <= skeleton.bottom() + px(1.));
    assert!(metadata.left() >= skeleton.right());

    ui.update(|window, app| {
        view.update(app, |view, cx| {
            assert!(
                view.viewport
                    .apply_encryption([(id, super::encryption::EncryptedPresentation::Failed)])
            );
            cx.notify();
        });
        window.draw(app).clear();
    });
    let error = ui
        .debug_bounds("history-encrypted-error-line-00000000-0000-0000-0000-000000000034")
        .unwrap();
    let retry = ui
        .debug_bounds("retry-encrypted-00000000-0000-0000-0000-000000000034")
        .unwrap();
    assert_eq!(error.size.height, px(36.));
    assert!(error.contains(&retry.center()));
}

/// Показывает служебную историю по центру без использования внешности бабла автора.
#[gpui::test]
fn encrypted_key_service_uses_a_centered_history_row(cx: &mut TestAppContext) {
    let id = Uuid::from_u128(52);
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        52..53,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    page.messages[0].body = MessageBody::KeyService {
        payload: KeyServicePayload::Announced {
            key_uuid: Uuid::from_u128(9),
        },
        canonical_id: None,
    };
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        page.clone(),
        ui,
    );

    let toggle = "history-service-toggle-00000000-0000-0000-0000-000000000034";
    let service = "history-key-service-00000000-0000-0000-0000-000000000034";
    let divider = "history-service-divider-00000000-0000-0000-0000-000000000034";
    assert_eq!(ui.debug_bounds(toggle).unwrap().size.height, px(28.));
    assert_eq!(ui.debug_bounds(divider).unwrap().size.height, px(36.));
    assert!(
        ui.debug_bounds(service).is_none(),
        "одно событие тоже сворачивается"
    );
    let anchor = ui.read(|app| {
        let (viewport, row) = view.read(app).tested_history_row_bounds(id).unwrap();
        ReadingAnchor {
            id,
            y: row.top() - viewport.top(),
        }
    });
    ui.update(|window, app| {
        view.update(app, |view, cx| {
            view.viewport.restore_position(Some(anchor));
            view.viewport.replace(
                &page,
                &[],
                None,
                Position::Restore(anchor),
                Uuid::new_v4(),
                None,
            );
            cx.notify();
        });
        window.draw(app).clear();
    });
    assert!(
        ui.debug_bounds(service).is_none(),
        "восстановление опоры оставляет группу свёрнутой"
    );
    let restored = ui.read(|app| {
        let (viewport, row) = view.read(app).tested_history_row_bounds(id).unwrap();
        row.top() - viewport.top()
    });
    assert_eq!(restored, anchor.y);
    click(ui, toggle);
    ui.run_until_parked();
    let service = ui.debug_bounds(service).unwrap();
    let row = ui.read(|app| view.read(app).tested_history_row_bounds(id).unwrap().1);
    assert!((service.center().x - row.center().x).abs() <= px(1.));
    assert!(ui.debug_bounds("message-bubble-surface").is_none());
    assert!(ui.debug_bounds("message-meta").is_none());
}

/// Объединяет соседние события разных авторов и открывает точный UUID по переходу.
#[gpui::test]
fn service_history_group_reveals_exact_member_from_history_and_around(cx: &mut TestAppContext) {
    let second = Uuid::from_u128(54);
    let initial = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &initial);
    let mut page = window(
        initial.route.scope,
        52..56,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for (index, row) in page.messages[1..3].iter_mut().enumerate() {
        row.metadata.author_id = Some(Uuid::from_u128(920 + index as u128));
        row.body = MessageBody::KeyService {
            payload: KeyServicePayload::Announced {
                key_uuid: Uuid::from_u128(9),
            },
            canonical_id: None,
        };
    }
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        page.clone(),
        ui,
    );
    let summary = "history-service-toggle-00000000-0000-0000-0000-000000000035";
    let second_summary = "history-service-toggle-00000000-0000-0000-0000-000000000036";
    assert!(ui.debug_bounds(summary).is_some());
    assert!(ui.debug_bounds(second_summary).is_none());
    assert!(ui.read(|app| view.read(app).can_reveal_message(second)));
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(second).is_none()));
    ui.update(|_, app| view.update(app, |view, cx| view.reveal_message(second, cx)));
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(second).is_some()));
    click(ui, summary);
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(second).is_none()));

    let around = address(ChatEntry::Around(second));
    let (view, ui, requests) = scenario(cx, &around);
    answer(
        request(&requests, Load::Open(ChatEntry::Around(second))),
        page,
        ui,
    );
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(second).is_some()));
}

/// Сохраняет клавиатурное управление группой, когда догрузка меняет её первый UUID.
#[gpui::test]
fn service_history_toggle_keeps_keyboard_focus_after_prepend(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        51..55,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for row in &mut page.messages[..3] {
        row.body = MessageBody::KeyService {
            payload: KeyServicePayload::Announced {
                key_uuid: Uuid::from_u128(9),
            },
            canonical_id: None,
        };
    }
    let mut initial = page.clone();
    initial.messages.remove(0);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        initial,
        ui,
    );

    click(
        ui,
        "history-service-toggle-00000000-0000-0000-0000-000000000034",
    );
    let member = Uuid::from_u128(53);
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(member).is_some()));
    let focus = ui.update(|window, app| window.focused(app)).unwrap();
    ui.update(|window, app| {
        view.update(app, |view, cx| {
            // Сохраняем видимость кнопки и проверяем отдельно её клавиатурное состояние.
            view.viewport
                .replace(&page, &[], None, Position::Tail, Uuid::new_v4(), None);
            cx.notify();
        });
        window.draw(app).clear();
    });
    assert!(
        ui.debug_bounds("history-service-toggle-00000000-0000-0000-0000-000000000033")
            .is_some()
    );
    assert_eq!(ui.update(|window, app| window.focused(app)), Some(focus));
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert!(ui.read(|app| view.read(app).tested_history_row_bounds(member).is_none()));
}

/// Раскрывает новые события у известного хвоста и оставляет догруженную историю свёрнутой.
#[gpui::test]
fn service_history_auto_opens_only_after_a_confirmed_tail(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    for (newer, refreshing, opened) in [
        (HistoryEdge::End, false, true),
        (HistoryEdge::More("next".into()), false, false),
        (HistoryEdge::End, true, false),
    ] {
        let (view, ui, requests) = scenario(cx, &address);
        let initial = window(
            address.route.scope,
            52..53,
            HistoryEdge::End,
            HistoryEdge::End,
        );
        answer(
            request(&requests, Load::Open(ChatEntry::Latest)),
            initial.clone(),
            ui,
        );
        let mut previous = initial;
        previous.newer = newer;
        previous.needs_refresh = refreshing;
        let event = Uuid::from_u128(53);
        let mut page = window(
            address.route.scope,
            52..54,
            HistoryEdge::End,
            HistoryEdge::End,
        );
        page.messages[1].body = MessageBody::KeyService {
            payload: KeyServicePayload::Announced {
                key_uuid: Uuid::from_u128(9),
            },
            canonical_id: None,
        };
        ui.update(|window, app| {
            view.update(app, |view, cx| {
                for snapshot in [&previous, &page] {
                    view.viewport.replace(
                        snapshot,
                        &[],
                        None,
                        Position::Tail,
                        Uuid::new_v4(),
                        None,
                    );
                }
                cx.notify();
            });
            window.draw(app).clear();
        });
        assert!(ui.read(|app| view.read(app).can_reveal_message(event)));
        assert_eq!(
            ui.debug_bounds("history-key-service-00000000-0000-0000-0000-000000000035")
                .is_some(),
            opened,
        );
    }
}

/// Убирает ожидание только у запроса, которому адресован подтверждённый ответ.
#[gpui::test]
fn service_history_summary_matches_the_exact_answer(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    for (recipient_device_id, has_status) in [("receiver", false), ("another", true)] {
        let (_, ui, requests) = scenario(cx, &address);
        let key = Uuid::from_u128(9);
        let request_id = Uuid::from_u128(52);
        let mut page = window(
            address.route.scope,
            52..54,
            HistoryEdge::End,
            HistoryEdge::End,
        );
        page.messages[0].body = MessageBody::KeyService {
            payload: KeyServicePayload::Request {
                key_uuid: key,
                device_id: "receiver".into(),
                device_name: "Test device".into(),
                public_key: "test".into(),
            },
            canonical_id: None,
        };
        page.messages[1].body = MessageBody::KeyService {
            payload: KeyServicePayload::Grant {
                target: workspace_core::storage::KeyResponseTarget {
                    key_uuid: key,
                    request_message_uuid: request_id,
                    sender_device_id: "sender".into(),
                    recipient_device_id: recipient_device_id.into(),
                },
                content: "test".into(),
            },
            canonical_id: None,
        };
        answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);
        assert_eq!(
            ui.debug_bounds("history-service-status-00000000-0000-0000-0000-000000000034")
                .is_some(),
            has_status,
        );
    }
}

/// Проверяет автоматические и заданные автором переносы в видимой истории.
#[gpui::test]
fn history_wraps_text_only_when_needed(cx: &mut TestAppContext) {
    const SENTENCE: &str = "Это сообщение помещается в одну строку";
    const FIRST_LINE: &str = "Первая строка";
    const SECOND_LINE: &str = "Вторая строка";
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..4,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    page.messages[0].body = MessageBody::Markdown(SENTENCE.into());
    page.messages[1].body = MessageBody::Markdown(format!("{FIRST_LINE}  \n{SECOND_LINE}"));
    page.messages[2].body = MessageBody::Markdown(format!("Начало{}конец", " ".repeat(200)));
    let sentence_id = page.messages[0].id;
    let multiline_id = page.messages[1].id;
    let spaces_id = page.messages[2].id;
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    // Возвращаем прежнюю ширину, чтобы проверить повторную раскладку той же строки истории.
    for (width, should_wrap) in [(630., false), (340., true), (630., false)] {
        ui.simulate_resize(size(px(width), px(560.)));
        ui.run_until_parked();
        ui.read(|app| {
            let viewport = &view.read(app).viewport;
            let sentence = viewport
                .tested_text_layout(sentence_id)
                .expect("сообщение видно в истории");
            let last_letter = SENTENCE.char_indices().last().unwrap().0;
            let first = sentence.position_for_index(0).expect("начало сообщения");
            let last = sentence
                .position_for_index(last_letter)
                .expect("последняя буква сообщения");
            assert_eq!(
                last.y > first.y,
                should_wrap,
                "ширина окна {width}: {:?}",
                sentence.wrapped_text()
            );
            let multiline = viewport
                .tested_text_layout(multiline_id)
                .expect("сообщение с явным переносом видно в истории");
            assert!(
                multiline
                    .wrapped_text()
                    .starts_with(&format!("{FIRST_LINE}\n{SECOND_LINE}")),
                "ширина окна {width}: {:?}",
                multiline.wrapped_text()
            );
            let spaces = viewport
                .tested_text_layout(spaces_id)
                .expect("сообщение с пробелами видно в истории");
            assert!(
                spaces.wrapped_text().starts_with("Начало конец"),
                "пробелы в абзаце не должны растягивать строку при ширине {width}"
            );
        });
    }
}

/// Сохраняет ширину входящего текста и прижимает время к углу полосы реакций.
#[gpui::test]
fn reaction_does_not_narrow_the_incoming_message(cx: &mut TestAppContext) {
    const SENTENCE: &str =
        "ща прокачу девсборку графаны и если все ок, то волью ее и проставлю тег";
    const REACTIONS: [(&str, &str); 8] = [
        (
            "👍",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-👍",
        ),
        (
            "😂",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-😂",
        ),
        (
            "😮",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-😮",
        ),
        (
            "😢",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-😢",
        ),
        (
            "👏",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-👏",
        ),
        (
            "🔥",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-🔥",
        ),
        (
            "🎉",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-🎉",
        ),
        (
            "🚀",
            "history-reaction-chip-00000000-0000-0000-0000-000000000002-🚀",
        ),
    ];
    let address = address(ChatEntry::Latest);
    cx.update(|app| {
        Preferences::select(app, Some(&address.route.owner));
        Preferences::update(app, |settings| settings.language = Language::Ru).unwrap();
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, _events) = RuntimeClient::start_in(profile.path().to_owned()).unwrap();
    let local =
        chrono::NaiveDateTime::parse_from_str("2026-11-18 20:26", "%Y-%m-%d %H:%M").unwrap();
    let timestamp = crate::platform::message_time::local_datetime_to_utc(local)
        .expect("для тестовой даты существует местное время 20:26");
    let last_letter = SENTENCE.char_indices().last().unwrap().0;
    let variants = [
        ("обычный текст", SENTENCE.to_owned(), false),
        ("конечный пробел с кэшем", format!("{SENTENCE} "), true),
        (
            "форматирование и ссылка",
            SENTENCE.replace(
                "девсборку графаны",
                "**девсборку** [графаны](https://example.test/)",
            ),
            false,
        ),
    ];
    for (variant, markdown, with_cache) in variants {
        let (view, ui, requests) = scenario(cx, &address);
        // История приходит из тестового источника, а рабочие кнопки реакций требуют Runtime.
        ui.update(|_, app| {
            view.update(app, |view, _| view.avatar_runtime = Some(runtime.clone()));
        });
        let mut page = window(
            address.route.scope,
            (if with_cache { 1 } else { 2 })..3,
            HistoryEdge::End,
            HistoryEdge::End,
        );
        if with_cache {
            // Закрытый сосед включает кэш вида для обычного сообщения в рабочем списке.
            page.messages[0].body = MessageBody::Encrypted {
                key_id: Uuid::from_u128(9),
                ciphertext: "test".into(),
            };
        }
        let target = page.messages.last_mut().unwrap();
        target.body = MessageBody::Markdown(markdown);
        target.metadata.created_at = timestamp.clone();
        let message_id = target.id;
        ui.simulate_resize(size(px(1000.), px(620.)));

        for (step, reaction_count) in [1, 0, 1, REACTIONS.len()].into_iter().enumerate() {
            let reactions = &REACTIONS[..reaction_count];
            page.messages.last_mut().unwrap().reactions = reactions
                .iter()
                .map(|&(emoji, _)| workspace_core::storage::MessageReaction {
                    emoji: emoji.into(),
                    count: 1,
                    users: None,
                    is_own: false,
                })
                .collect();
            let load = if step == 0 {
                Load::Open(ChatEntry::Latest)
            } else {
                sync(
                    &view,
                    ui,
                    &address,
                    SyncChange::HistoryMessageReactionsChanged { message_id },
                );
                Load::Read(page.id)
            };
            answer(request(&requests, load), page.clone(), ui);
            let accepted = ui.read(|app| {
                let State::Ready(history) = &view.read(app).state else {
                    panic!("{variant}, шаг {step}: история не принята");
                };
                history
                    .messages
                    .iter()
                    .find(|message| message.id == message_id)
                    .expect("сообщение осталось в истории")
                    .reactions
                    .len()
            });
            assert_eq!(
                accepted, reaction_count,
                "{variant}, шаг {step}: снимок реакций"
            );

            for (width, expected_lines) in [(1000., 1..=1), (360., 2..=6), (1000., 1..=1)] {
                ui.simulate_resize(size(px(width), px(620.)));
                ui.run_until_parked();
                let (layout, row) = ui.read(|app| {
                    let viewport = &view.read(app).viewport;
                    (
                        viewport
                            .tested_text_layout(message_id)
                            .expect("текст виден"),
                        viewport.tested_bounds(message_id).expect("бабл виден"),
                    )
                });
                let text = layout.text();
                let context = format!("{variant}, шаг {step}, ширина окна {width}");
                assert_eq!(text.trim_end(), SENTENCE, "{context}");
                let first = layout.position_for_index(0).expect("первая буква");
                let last = layout
                    .position_for_index(last_letter)
                    .expect("последняя буква");
                let lines = ((last.y - first.y) / layout.line_height()).round() as usize + 1;
                assert!(
                    expected_lines.contains(&lines),
                    "{context}, границы {:?}, строки {:?}",
                    layout.bounds(),
                    layout.wrapped_text()
                );
                if with_cache {
                    // При повторном использовании кадра GPUI не записывает тестовые селекторы.
                    ui.update(|window, app| {
                        window.refresh();
                        window.draw(app).clear();
                    });
                }
                if !reactions.is_empty() {
                    let footer = ui
                        .debug_bounds("message-block-footer")
                        .expect("нижняя секция видна");
                    let time = ui
                        .debug_bounds("message-block-footer-time")
                        .expect("время видно под текстом");
                    assert!(
                        time.top() >= last.y + layout.line_height() - px(1.),
                        "{context}: время под последней строкой текста"
                    );
                    assert!(
                        time.bottom() <= row.bottom() + px(1.),
                        "{context}: время внутри бабла"
                    );
                    let chips = reactions
                        .iter()
                        .map(|&(_, selector)| ui.debug_bounds(selector).expect("реакция видна"))
                        .collect::<Vec<_>>();
                    for chip in &chips {
                        assert!(
                            chip.top() >= last.y + layout.line_height() - px(1.),
                            "{context}: реакция под текстом"
                        );
                        assert!(
                            chip.right() < time.left(),
                            "{context}: справа от реакций есть место для времени"
                        );
                    }
                    let last_chip_bottom = chips.iter().map(|chip| chip.bottom()).max().unwrap();
                    assert_eq!(time.right(), footer.right(), "{context}: время справа");
                    assert_eq!(time.bottom(), footer.bottom(), "{context}: время внизу");
                    if !with_cache {
                        // В окне с одним сообщением селектор поверхности однозначен.
                        let surface = ui.debug_bounds("message-bubble-surface").unwrap();
                        assert_eq!(time.right(), surface.right() - px(12.), "{context}");
                        assert_eq!(time.bottom(), surface.bottom() - px(8.), "{context}");
                    }
                    assert_eq!(
                        last_chip_bottom,
                        time.bottom(),
                        "{context}: последний ряд реакций и время на одном уровне"
                    );
                    if reaction_count > 1 && width == 360. {
                        assert!(
                            chips.iter().any(|chip| chip.bottom() < last_chip_bottom),
                            "{context}: на узком окне реакции переносятся"
                        );
                    }
                } else {
                    let body = ui
                        .debug_bounds("message-body")
                        .expect("время снова внутри тела");
                    let time = ui.debug_bounds("message-meta").expect("время видно");
                    assert_eq!(
                        time.bottom(),
                        body.bottom(),
                        "{context}: нижний край времени"
                    );
                    assert_eq!(time.right(), body.right(), "{context}: правый край времени");
                }
            }
        }
    }

    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        crate::gpui_client::contracts::RuntimeExit::Clean
    );
}

/// Сохраняет резерв времени в обычном абзаце после карточки цитаты.
#[gpui::test]
fn mixed_quote_and_terminal_paragraph_keep_inline_metadata(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let original = Uuid::from_u128(900);
    page.messages[0].body = MessageBody::Markdown(
        format!(
            "[Участник](urn:quote:{original})\n\n{}",
            "Последний обычный абзац. ".repeat(14)
        )
        .into(),
    );
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let terminal = ui
        .debug_bounds("history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-0")
        .expect("последний текстовый блок получил резерв времени");
    let body = ui.debug_bounds("message-body").unwrap();
    let metadata = ui.debug_bounds("message-meta").unwrap();
    assert!(
        terminal.size.height >= px(30.),
        "абзац должен переноситься: {terminal:?}"
    );
    assert_eq!(metadata.bottom(), body.bottom());
    assert_eq!(metadata.right(), body.right());
}

/// Рисует обе строки блока кода после цитаты в рабочей истории.
#[gpui::test]
fn fenced_code_after_quote_keeps_two_lines(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let original = Uuid::from_u128(900);
    page.messages[0].body = MessageBody::Markdown(format!(
        "[Участник](urn:quote:{original})\n\n~~~rust\nlet a = 1;\nlet b = 2;\n~~~\n"
    ));
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let code = [
        "history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-0",
        "history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-1",
    ]
    .into_iter()
    .find_map(|selector| ui.debug_bounds(selector))
    .expect("блок кода после цитаты виден");
    let slot = ui
        .debug_bounds("history-message-00000000-0000-0000-0000-000000000001")
        .expect("доступная ширина строки измерена");
    let bubble = ui
        .debug_bounds("message-bubble-surface")
        .expect("бабл виден");
    assert!((code.size.height - px(40.)).abs() <= px(1.), "{code:?}");
    assert!(code.size.width > px(0.) && code.right() <= bubble.right() + px(1.));
    assert!(bubble.size.width <= slot.size.width * 0.88 + px(1.));
}

/// Пересылка в теле не мешает резерву завершающего обычного абзаца.
#[gpui::test]
fn terminal_paragraph_after_forward_keeps_inline_metadata(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let original = Uuid::from_u128(901);
    page.messages[0].body = MessageBody::Markdown(
        format!(
            "[Пересланное](urn:forward:{original}?snapshot=U2VjcmV0)\n\n{}",
            "Последний обычный абзац. ".repeat(14)
        )
        .into(),
    );
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let terminal = ui
        .debug_bounds("history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-0")
        .expect("после карточки пересылки есть завершающий абзац с резервом");
    let body = ui.debug_bounds("message-body").unwrap();
    let metadata = ui.debug_bounds("message-meta").unwrap();
    assert!(terminal.size.height >= px(30.));
    assert_eq!(metadata.bottom(), body.bottom());
    assert_eq!(metadata.right(), body.right());
}

/// Оставляет ссылку, закрытый фрагмент и соседний текст в одном ряду, пока хватает места.
#[gpui::test]
fn history_wraps_mixed_inline_parts_only_when_needed(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let stream = "956f084e-8992-4334-a6de-fe84ac055e46";
    let key = "e70f0d95-6784-4125-8dfd-83eac755cecf";
    page.messages[0].body = MessageBody::Markdown(format!(
        "Перед [обычной ссылкой](https://example.test) [спойлером](urn:secret:v1:{stream}:{key}:AQID) после"
    ));
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    for (width, fits) in [(630., true), (340., false), (630., true)] {
        ui.simulate_resize(size(px(width), px(560.)));
        ui.run_until_parked();
        let link = ui
            .debug_bounds("history-inline-00000000-0000-0000-0000-000000000001-0")
            .expect("открытый текст и ссылка видны");
        let fragment = ui
            .debug_bounds("history-fragment-flow-00000000-0000-0000-0000-000000000001-0")
            .expect("закрытый фрагмент виден");
        let trailing_word = ui
            .debug_bounds(
                "history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-1",
            )
            .expect("слово после фрагмента видно");
        assert_eq!(
            (trailing_word.top() - link.top()).abs() <= px(1.),
            fits,
            "ширина окна {width}: ссылка {link:?}, фрагмент {fragment:?}, слово {trailing_word:?}"
        );
        if fits {
            assert!((fragment.top() - link.top()).abs() <= px(1.));
            assert!(link.right() <= fragment.left() + px(1.));
            assert!(fragment.right() <= trailing_word.left() + px(1.));
        }
    }
}

/// Проверяет перенос открытого текста и времени после двух защищённых фрагментов.
#[gpui::test]
fn multiple_secret_fragments_keep_body_geometry_at_different_widths(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let stream = "956f084e-8992-4334-a6de-fe84ac055e46";
    let first_key = "e70f0d95-6784-4125-8dfd-83eac755cecf";
    let second_key = "e70f0d95-6784-4125-8dfd-83eac755ced0";
    page.messages[0].body = MessageBody::Markdown(
        format!(
            "До   [обычной ссылки](https://example.test/path) [первого](urn:secret:v1:{stream}:{first_key}:AQID) между   ними [второго](urn:secret:v1:{stream}:{second_key}:BAUG) после\n\n{} Сверхдлинноесловобезпробеловдолжнопереноситьсявнутрипузыря",
            "Завершающий текст должен переноситься рядом со временем. ".repeat(8),
        )
        .into(),
    );
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let measure = |ui: &mut VisualTestContext| {
        let body = ui
            .debug_bounds("message-body")
            .expect("Тело сообщения видно");
        let metadata = ui
            .debug_bounds("message-meta")
            .expect("Время сообщения видно");
        assert!(
            ui.debug_bounds("history-inline-00000000-0000-0000-0000-000000000001-0")
                .is_some(),
            "Обычная ссылка сохраняет свой inline-компонент рядом с фрагментами"
        );
        let inline = ui
            .debug_bounds("history-inline-00000000-0000-0000-0000-000000000001-0")
            .unwrap();
        assert!(
            inline.size.width > px(48.) && inline.size.height <= px(42.),
            "Обычная Markdown-ссылка должна оставаться горизонтальной: bounds={inline:?}"
        );
        let first_fragment = ui
            .debug_bounds("history-fragment-flow-00000000-0000-0000-0000-000000000001-0")
            .expect("Первый защищённый элемент занимает место в потоке");
        let second_fragment = ui
            .debug_bounds("history-fragment-flow-00000000-0000-0000-0000-000000000001-1")
            .expect("Второй защищённый элемент занимает отдельное место");
        let words = (0..32)
            .filter_map(|index| {
                let selector = format!(
                    "history-markdown-run-history-body-00000000-0000-0000-0000-000000000001-{index}"
                );
                ui.debug_bounds(Box::leak(selector.into_boxed_str()))
                    .map(|bounds| (index, bounds))
            })
            .collect::<Vec<_>>();
        for (index, bounds) in &words {
            assert!(
                bounds.size.width > px(8.) && bounds.size.height < px(100.),
                "Текстовый фрагмент не должен превращаться в узкую вертикальную колонку: run={index}, bounds={bounds:?}"
            );
        }
        let first_middle_word = words
            .iter()
            .find(|(index, _)| *index == 0)
            .map(|(_, bounds)| *bounds)
            .expect("Открытое слово между фрагментами видно");
        let last_word = words
            .last()
            .map(|(_, bounds)| *bounds)
            .expect("Завершающие слова сообщения видны");
        let precedes = |left: gpui::Bounds<gpui::Pixels>, right: gpui::Bounds<gpui::Pixels>| {
            left.top() < right.top() || (left.top() == right.top() && left.right() <= right.left())
        };
        assert!(
            precedes(inline, first_fragment),
            "Ссылка должна идти перед первым фрагментом"
        );
        assert!(
            precedes(first_fragment, first_middle_word)
                && precedes(first_middle_word, second_fragment),
            "Открытый текст должен оставаться между двумя фрагментами"
        );
        assert!(
            precedes(second_fragment, last_word),
            "Хвост должен идти после второго фрагмента"
        );
        assert_eq!(metadata.bottom(), body.bottom());
        assert_eq!(metadata.right(), body.right());
        let row = ui
            .debug_bounds("history-message-00000000-0000-0000-0000-000000000001")
            .expect("Пузырь сообщения виден");
        assert!(
            body.right() <= row.right(),
            "Текст не выходит за ширину бабла"
        );
        (body.size, row.size)
    };

    let wide = measure(ui);
    ui.simulate_resize(size(px(250.), px(400.)));
    ui.run_until_parked();
    let narrow = measure(ui);
    assert!(
        narrow.0.height > wide.0.height,
        "Два фрагмента и открытый текст должны переложиться по узкой ширине: {wide:?} → {narrow:?}"
    );
    assert!(narrow.1.height > wide.1.height);
}

/// У хвоста дельта двух строк не пересобирает вид неподвижного обычного бабла.
#[gpui::test]
fn encrypted_history_keeps_tail_and_plain_render_in_the_first_frame(cx: &mut TestAppContext) {
    let control = Uuid::from_u128(55);
    let moved = Uuid::from_u128(53);
    let sealed = [Uuid::from_u128(52), Uuid::from_u128(54)];
    let address = address(ChatEntry::Latest);
    let (_engine, readable) = opened_encrypted_body(&address);
    let (view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        52..56,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for row in &mut page.messages {
        if sealed.contains(&row.id) {
            row.body = MessageBody::Encrypted {
                key_id: Uuid::from_u128(9),
                ciphertext: "test".into(),
            };
        }
    }
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);
    let sample = |app: &App| {
        let view = view.read(app);
        let (viewport, bounds) = view.tested_history_row_bounds(control).unwrap();
        let moved_y = view.tested_message_window_y(moved).unwrap();
        (
            viewport.bottom() - bounds.bottom(),
            view.tested_bubble_renders(control, app).unwrap(),
            view.viewport.tested_body_identity(control).unwrap(),
            view.viewport.tested_body_identity(moved).unwrap(),
            view.tested_bubble_renders(moved, app).unwrap(),
            moved_y,
        )
    };
    let before = ui.update(|window, app| {
        // Сначала обычный бабл измеряется, затем GPUI использует вид с известной высотой.
        window.draw(app).clear();
        window.draw(app).clear();
        sample(app)
    });
    let after = ui.update(|window, app| {
        view.update(app, |view, cx| {
            let changes = sealed.map(|id| (id, readable.clone()));
            assert!(view.viewport.apply_encryption(changes));
            cx.notify();
        });
        window.draw(app).clear();
        sample(app)
    });
    assert_eq!(
        (before.0, before.1, before.2, before.3),
        (after.0, after.1, after.2, after.3)
    );
    // GPUI переносит уже подготовленную строку в новые экранные координаты.
    assert_ne!(before.5, after.5);
    assert!(after.4 > before.4);
}

/// Показывает загруженную цель в первом кадре и восстанавливает прежнее место без загрузки.
#[gpui::test]
fn loaded_message_reveal_centers_and_restores_reading(cx: &mut TestAppContext) {
    const MARK: &str = "history-message-mark-00000000-0000-0000-0000-000000000028";
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let ids = 1..160;
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(address.route.scope, ids, HistoryEdge::End, HistoryEdge::End),
        ui,
    );
    let target = Uuid::from_u128(40);
    let saved = ui.update(|window, app| {
        view.update(app, |view, cx| {
            view.viewport.list().scroll_to(gpui::ListOffset {
                item_ix: 91,
                offset_in_item: px(11.),
            });
            cx.notify();
        });
        window.refresh();
        window.draw(app).clear();
        view.read(app).reading_position().unwrap()
    });
    ui.update(|window, app| {
        view.update(app, |view, cx| {
            assert!(view.can_reveal_message(target));
            assert!(view.viewport.tested_bounds(target).is_none());
            view.reveal_message(target, cx);
        });
        window.refresh();
        window.draw(app).clear();
        let viewport = &view.read(app).viewport;
        let row = viewport.tested_bounds(target).unwrap();
        let screen = viewport.list().viewport_bounds();
        assert!((row.center().y - screen.center().y + px(6.)).abs() <= px(1.));
    });
    assert!(ui.debug_bounds(MARK).is_some());

    ui.update(|window, app| {
        view.update(app, |view, cx| {
            assert!(view.restore_reading_position(Some(saved), cx))
        });
        window.refresh();
        window.draw(app).clear();
        let restored = view.read(app).reading_position().unwrap();
        assert_eq!(restored.id, saved.id);
        assert!((restored.y - saved.y).abs() <= px(1.));
    });
    assert!(ui.debug_bounds(MARK).is_none());
    assert!(requests.try_recv().is_err());
}

/// Меняет окно в существующем разговоре и сразу показывает отмеченную цель.
#[gpui::test]
fn prepared_message_reveal_centers_the_first_frame(cx: &mut TestAppContext) {
    const MARK: &str = "history-message-mark-00000000-0000-0000-0000-000000000028";
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            90..160,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    let target = Uuid::from_u128(40);
    let mut target_address = address.clone();
    target_address.route.entry = ChatEntry::Around(target);
    let prepared = super::PreparedMessageHistory {
        address: target_address,
        snapshot: Snapshot {
            sent: Vec::new(),
            first_unread: None,
            unread_checked: false,
            window: window(
                address.route.scope,
                1..85,
                HistoryEdge::End,
                HistoryEdge::End,
            ),
            outbox: None,
            media_access: None,
        },
        checked: Vec::new(),
        encryption_revision: None,
        key_changes: None,
        flight: super::Flight {
            id: Uuid::new_v4(),
            load: Load::Open(ChatEntry::Around(target)),
        },
    };
    ui.update(|window, app| {
        view.update(app, |view, cx| {
            assert!(!view.can_reveal_message(target));
            assert!(view.apply_prepared_message(prepared, cx));
        });
        window.refresh();
        window.draw(app).clear();
        let chat = view.read(app);
        assert_eq!(chat.address(), &address);
        let row = chat.viewport.tested_bounds(target).unwrap();
        let screen = chat.viewport.list().viewport_bounds();
        assert!((row.center().y - screen.center().y + px(6.)).abs() <= px(1.));
    });
    assert!(ui.debug_bounds(MARK).is_some());
    assert!(requests.try_recv().is_err());

    ui.update(|_, app| {
        view.update(app, |view, cx| {
            assert!(view.restore_reading_position(None, cx))
        });
    });
    ui.run_until_parked();
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageCreated {
            scope: address.route.scope,
            message_id: Uuid::from_u128(85),
        },
    );
    answer(
        request(&requests, Load::Read(41)),
        window(
            address.route.scope,
            1..85,
            HistoryEdge::End,
            HistoryEdge::Unchecked,
        ),
        ui,
    );
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            1..86,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    assert!(ui.read(|app| view.read(app).viewport.y(Uuid::from_u128(85)).is_some()));
}

/// Проверяет открытие у цели, ввод пользователя и неизменность координаты после страницы и события.
#[gpui::test]
fn preserves_visible_uuid_during_pages_and_updates(cx: &mut TestAppContext) {
    let anchor = Uuid::from_u128(52);
    let address = address(ChatEntry::Around(anchor));
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(ChatEntry::Around(anchor))),
        reading(&address, 52..80),
        ui,
    );
    assert!(ui.debug_bounds("history-older").is_none());
    assert!(ui.debug_bounds("history-newer").is_none());
    let heading = ui.debug_bounds("conversation-heading").unwrap();
    let history = ui.debug_bounds("conversation-history-focus").unwrap();
    assert!((history.top() - heading.bottom()).abs() <= px(1.));
    let original = ui.read(|cx| view.read(cx).viewport.y(anchor).expect("цель видна"));
    assert!(
        original.abs() <= 1.,
        "Цель у верхнего края, получено {original} px"
    );

    // Частично читаем строку, чтобы проверить восстановление смещения внутри неё.
    ui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.viewport.list().scroll_by(px(11.));
            cx.notify();
        })
    });
    ui.run_until_parked();
    let before = ui.read(|cx| view.read(cx).viewport.y(anchor).unwrap());
    assert!(
        (before + 11.).abs() <= 1.,
        "Часть опоры скрыта, получено {before} px"
    );
    scroll_history(ui, 1.);
    let older = request(&requests, Load::Extend(41, HistoryDirection::Older));
    scroll_history(ui, 1.);
    assert!(
        requests.try_recv().is_err(),
        "Повторный жест не запускает второй запрос"
    );
    let before = ui.read(|cx| view.read(cx).viewport.y(anchor).unwrap());
    older.finish(Err(Failure::Unavailable));
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("history-error").is_some(),
        "Ошибка показана"
    );
    click(ui, "history-retry");
    answer(
        request(&requests, Load::Extend(41, HistoryDirection::Older)),
        reading(&address, 1..80),
        ui,
    );
    let after = ui.read(|cx| view.read(cx).viewport.y(anchor).unwrap());
    assert!(
        (before - after).abs() <= 1.,
        "После старой страницы дата переехала к началу дня, опора {before} → {after} px"
    );

    for _ in 0..60 {
        scroll_history(ui, -80.);
        if ui.read(|cx| view.read(cx).active.is_some()) {
            break;
        }
    }
    let (anchor, before) = ui.read(|cx| {
        let view = view.read(cx);
        let anchor = view.viewport.saved_anchor().unwrap().id;
        (anchor, view.viewport.y(anchor).unwrap())
    });
    answer(
        request(&requests, Load::Extend(41, HistoryDirection::Newer)),
        reading(&address, 1..100),
        ui,
    );
    let after = ui.read(|cx| view.read(cx).viewport.y(anchor).unwrap());
    assert!(
        (before - after).abs() <= 1.,
        "После новой страницы {before} → {after} px"
    );
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageCreated {
            scope: address.route.scope,
            message_id: Uuid::from_u128(101),
        },
    );
    let mut updated = reading(&address, 1..102);
    let MessageBody::Markdown(text) = &mut updated.messages[49].body else {
        unreachable!("Стенд загружает обычный текст")
    };
    text.push_str("\nСтрока выше опоры выросла");
    answer(request(&requests, Load::Read(41)), updated, ui);
    let after = ui.read(|cx| view.read(cx).viewport.y(anchor).unwrap());
    assert!(
        (before - after).abs() <= 1.,
        "После обновления {before} → {after} px"
    );
}

/// Проверяет название темы, одну группу соседних сообщений и перенос в ширине из UI-05.
#[gpui::test]
fn fixed_topic_groups_and_wraps_at_both_panel_sizes(cx: &mut TestAppContext) {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/plans/roadmap/gpui-ui-parity-fixtures/scenes.json"
    )))
    .unwrap();
    let topic_id = Uuid::from_u128(1001);
    let mut address = address(ChatEntry::Latest);
    address.route.scope.topic_id = Some(topic_id);
    let topic = &fixture["channel"]["topics"][0];
    let channel_name = fixture["channel"]["title"].as_str().unwrap();
    let topic_name = topic["title"].as_str().unwrap();
    let catalog = ChatList {
        generation: address.generation,
        chats: Some(Arc::from([Chat {
            id: address.route.scope.stream_id,
            name: channel_name.to_owned(),
            direct: false,
            topics: vec![Topic {
                id: topic_id,
                name: topic_name.to_owned(),
                metadata: Default::default(),
            }],
            metadata: Default::default(),
        }])),
        status: ChatListStatus::Ready,
    };
    let mut session = AccountSession {
        owner: address.route.owner.clone(),
        generation: address.generation,
    };
    let (view, ui, requests) = scenario(cx, &address);
    session.owner.account_id = AccountId("other".into());
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_catalog(Some(&session), Some(&catalog), cx)
        })
    });
    assert!(ui.read(|app| view.read(app).heading.topic.is_none()));
    session.owner = address.route.owner.clone();
    session.generation.0 += 1;
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_catalog(Some(&session), Some(&catalog), cx)
        })
    });
    assert!(ui.read(|app| view.read(app).heading.topic.is_none()));
    session.generation = address.generation;
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_catalog(Some(&session), Some(&catalog), cx)
        })
    });
    assert!(ui.read(|app| view.read(app).heading.topic.as_deref() == Some(topic_name)));

    let mut page = window(
        address.route.scope,
        90..93,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for (message, row) in page
        .messages
        .iter_mut()
        .zip(topic["messages"].as_array().unwrap())
    {
        message.body = MessageBody::Markdown(row["text"].as_str().unwrap().to_owned());
        message.metadata.author_id = if row["author"] == "a" {
            address.route.owner.user_id.parse().ok()
        } else {
            Some(Uuid::from_u128(910))
        };
    }
    // Ещё одно длинное сообщение от того же автора в следующем дне.
    let mut next_day = page.messages[1].clone();
    next_day.id = Uuid::from_u128(93);
    next_day.metadata.created_at = HistoryTime::parse("2026-11-18T07:10:30Z").unwrap();
    assert_eq!(next_day.topic_id, topic_id);
    page.messages.push(next_day);
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);
    for (width, height) in [(1061., 819.), (340., 519.)] {
        ui.simulate_resize(size(px(width), px(height)));
        ui.run_until_parked();
        assert!(ui.debug_bounds("conversation-title").unwrap().size.width <= px(width));
        assert!(ui.debug_bounds("conversation-channel").is_some());
        assert!(
            ui.debug_bounds("history-avatar-00000000-0000-0000-0000-00000000005a")
                .is_none()
        );
        assert!(
            ui.debug_bounds("history-avatar-00000000-0000-0000-0000-00000000005b")
                .is_some()
        );
        assert!(
            ui.debug_bounds("history-avatar-00000000-0000-0000-0000-00000000005c")
                .is_none()
        );
        for id in [
            "history-date-00000000-0000-0000-0000-00000000005a",
            "history-date-00000000-0000-0000-0000-00000000005d",
        ] {
            assert!(ui.debug_bounds(id).is_some());
        }
    }
    let last_message = "history-message-00000000-0000-0000-0000-00000000005d";
    let narrow = ui.debug_bounds(last_message).unwrap();
    ui.simulate_resize(size(px(1061.), px(819.)));
    ui.run_until_parked();
    let wide = ui.debug_bounds(last_message).unwrap();
    assert!(
        narrow.size.height > wide.size.height,
        "Длинная строка переносится: {wide:?} → {narrow:?}"
    );
}

/// Измеряет снимок выделения из Electron по его полному тексту при изменении ширины.
#[gpui::test]
fn plain_forward_snapshot_wraps_at_available_width(cx: &mut TestAppContext) {
    use workspace_core::messenger::forward::ForwardReference;

    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let target = Uuid::from_u128(41);
    page.messages[0].body = MessageBody::Markdown(
        ForwardReference {
            id: target,
            author: "А".into(),
            snapshot: "Снимок пересылки занимает одну строку, когда места достаточно".into(),
            plain: true,
            source: None,
        }
        .to_markdown(),
    );
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let mut measure = |width| {
        ui.simulate_resize(size(px(width), px(560.)));
        ui.run_until_parked();
        let frame = ui
            .debug_bounds("history-forward-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-000000000029")
            .expect("карточка пересылки видна");
        let text = ui
            .debug_bounds("history-flow-text-history-forward-body-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-000000000029-0")
            .expect("литеральный снимок виден");
        assert!(text.right() <= frame.right() && text.bottom() <= frame.bottom());
        text.size
    };
    let wide = measure(760.);
    assert_eq!(wide.height, px(20.));
    let narrow = measure(340.);
    assert!(narrow.width < wide.width && narrow.height > wide.height);
    assert_eq!(measure(760.), wide);
}

/// Укладывает две пересылки подряд и увеличивает высоту текста при сужении окна.
#[gpui::test]
fn lays_out_consecutive_forward_snapshots_at_available_width(cx: &mut TestAppContext) {
    use workspace_core::messenger::forward::{ForwardReference, ForwardSource};

    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    const FIRST: &str =
        "history-forward-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-000000000029";
    const SECOND: &str =
        "history-forward-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-00000000002a";
    const BODY: &str = "history-forward-body-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-000000000029";
    const TIME: &str = "history-forward-time-00000000-0000-0000-0000-000000000001-00000000-0000-0000-0000-000000000029";
    const NEXT: &str = "history-message-00000000-0000-0000-0000-000000000002";
    let [first, second] = [41, 42].map(Uuid::from_u128);
    let forward = |id, snapshot: &str, plain| {
        ForwardReference {
            id,
            author: "Мария Петрова".into(),
            snapshot: snapshot.into(),
            plain,
            source: Some(ForwardSource {
                label: "Обсуждение проекта".into(),
                direct: false,
                created_at: HistoryTime::parse("2026-11-16T16:07:57Z").unwrap(),
            }),
        }
        .to_markdown()
    };
    let mut page = window(
        address.route.scope,
        1..3,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    page.messages[0].body = MessageBody::Markdown(format!(
        "{}\n\n{}",
        forward(first, "Проверка пересланного сообщения", false),
        forward(second, "Другой снимок с буквальным текстом", true),
    ));
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    let geometry = |ui: &mut VisualTestContext| {
        let first = ui.debug_bounds(FIRST).unwrap();
        let second = ui.debug_bounds(SECOND).unwrap();
        let next = ui.debug_bounds(NEXT).unwrap();
        let footer = ui.debug_bounds("message-block-footer").unwrap();
        let sent_at = ui.debug_bounds("message-block-footer-time").unwrap();
        assert!(
            first.bottom() <= second.top(),
            "Карточки пересеклись: {first:?}, {second:?}"
        );
        assert!(
            second.top() - first.bottom() <= px(8.),
            "Между карточками лишние пустые строки: {first:?}, {second:?}"
        );
        assert!(
            second.bottom() <= footer.top() && footer.bottom() <= next.top(),
            "У времени есть отдельная строка после карточек"
        );
        assert_eq!(first.right(), second.right());
        assert_eq!(second.right(), sent_at.right());
        let body = ui.debug_bounds(BODY).unwrap();
        let time = ui.debug_bounds(TIME).unwrap();
        assert!(time.bottom() < body.top() && body.bottom() < first.bottom());
        assert!(body.left() > first.left() && body.right() < first.right());
        body.size
    };
    let wide = geometry(ui);
    assert_eq!(
        wide.height,
        px(20.),
        "Снимок в широком окне занимает одну строку: {wide:?}"
    );
    ui.simulate_resize(size(px(250.), px(400.)));
    ui.run_until_parked();
    let narrow = geometry(ui);
    assert!(
        narrow.width < wide.width && narrow.height > wide.height,
        "Снимок переносится при сужении: {wide:?} → {narrow:?}"
    );
}

/// Показывает разделитель на местной полуночи и объединяет следующие строки того же дня.
#[gpui::test]
fn shows_date_separator_at_local_midnight(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (_, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        1..4,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    for (message, (date, time)) in page.messages.iter_mut().zip([
        ("2026-12-31", "23:59"),
        ("2027-01-01", "00:00"),
        ("2027-01-01", "00:01"),
    ]) {
        let local =
            chrono::NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M")
                .unwrap();
        message.metadata.created_at = crate::platform::message_time::local_datetime_to_utc(local)
            .expect("Дата стенда должна существовать в системном часовом поясе");
    }
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);

    assert!(
        ui.debug_bounds("history-message-00000000-0000-0000-0000-000000000003")
            .is_some()
    );
    for (selector, expected) in [
        ("history-date-00000000-0000-0000-0000-000000000001", true),
        ("history-date-00000000-0000-0000-0000-000000000002", true),
        ("history-date-00000000-0000-0000-0000-000000000003", false),
    ] {
        assert_eq!(ui.debug_bounds(selector).is_some(), expected, "{selector}");
    }
}

/// Проверяет, что при открытии без кэша скелетон сменяется первым настоящим сообщением.
#[gpui::test]
fn opening_without_cache_replaces_skeleton_with_messages(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let pending = request(&requests, Load::Open(ChatEntry::Latest));
    let message = "history-message-00000000-0000-0000-0000-000000000001";

    assert!(ui.debug_bounds("history-loading").is_some());
    assert!(ui.debug_bounds("conversation-history-focus").is_none());
    assert!(ui.debug_bounds(message).is_none());

    answer(
        pending,
        window(
            address.route.scope,
            1..2,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );

    assert!(ui.read(|app| matches!(view.read(app).state, State::Ready(_))));
    assert!(ui.debug_bounds(message).is_some());
}

/// Оставляет скелетон при пустом кэше до ответа, подтверждающего пустую историю.
#[gpui::test]
fn empty_cache_keeps_skeleton_until_server_confirms_empty_history(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let pending = request(&requests, Load::Open(ChatEntry::Latest));
    let empty = window(
        address.route.scope,
        0..0,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    pending
        .cache
        .send(Snapshot {
            sent: Vec::new(),
            first_unread: None,
            unread_checked: false,
            media_access: None,
            window: empty.clone(),
            outbox: Some(Vec::new()),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать кэш"));
    ui.run_until_parked();

    assert!(ui.read(|app| matches!(view.read(app).state, State::Opening)));
    assert!(ui.debug_bounds("history-loading").is_some());
    assert!(ui.debug_bounds("history-empty").is_none());

    pending
        .response
        .send(ConversationReply {
            address: pending.address,
            value: Ok(Some(Snapshot {
                sent: Vec::new(),
                first_unread: None,
                unread_checked: false,
                media_access: None,
                window: empty,
                outbox: Some(Vec::new()),
            })),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать сервер"));
    ui.run_until_parked();

    assert!(ui.read(|app| matches!(view.read(app).state, State::Ready(_))));
    assert!(ui.debug_bounds("history-empty").is_some());
}

/// Проверяет, что первичная ошибка сменяется по кнопке загрузкой и пустой темой.
#[gpui::test]
fn initial_error_retries_into_empty_topic(cx: &mut TestAppContext) {
    let mut address = address(ChatEntry::Latest);
    address.route.scope.topic_id = Some(Uuid::from_u128(1001));
    let (view, ui, requests) = scenario(cx, &address);
    assert!(ui.debug_bounds("conversation-heading").is_some());
    assert!(ui.debug_bounds("history-loading").is_some());
    request(&requests, Load::Open(ChatEntry::Latest)).finish(Err(Failure::Unavailable));
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-error").is_some());
    click(ui, "history-retry");
    assert!(ui.debug_bounds("history-loading").is_some());
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            0..0,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    assert!(ui.read(
        |app| matches!(&view.read(app).state, State::Ready(history) if history.messages.is_empty())
    ));
    assert!(ui.debug_bounds("history-empty").is_some());
}

/// Проверяет, что после сброса и отзыва доступа запоздалые страницы не возвращают старые строки.
#[gpui::test]
fn hides_revoked_and_reset_history_before_network_answers(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        reading(&address, 11..80),
        ui,
    );
    ui.update(|window, app| window.focus(&view.read(app).history_focus));
    ui.simulate_keystrokes("home");
    ui.run_until_parked();
    let delayed = request(&requests, Load::Extend(41, HistoryDirection::Older));
    let anchor = ui.read(|app| view.read(app).reading_position().unwrap());
    sync(&view, ui, &address, SyncChange::MessengerReset);
    let reopening = request(&requests, Load::Open(ChatEntry::Around(anchor.id)));
    answer(delayed, reading(&address, 1..80), ui);
    assert!(ui.read(|cx| matches!(view.read(cx).state, State::Opening)));
    let mut old_address = address.clone();
    old_address.revision.0 -= 1;
    sync(
        &view,
        ui,
        &old_address,
        SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(address.route.scope.stream_id)),
    );
    assert!(ui.read(|cx| matches!(view.read(cx).state, State::Opening)));
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(address.route.scope.stream_id)),
    );
    answer(reopening, reading(&address, 31..80), ui);
    assert!(ui.read(|cx| matches!(view.read(cx).state, State::Failed(Failure::AccessLost))));
    assert!(
        ui.debug_bounds("history-error").is_some(),
        "Отзыв виден в окне"
    );
}

/// Проверяет исчезнувшую цель и пользовательский переход к хвосту из сообщения об ошибке.
#[gpui::test]
fn missing_target_can_open_latest_and_follow_tail(cx: &mut TestAppContext) {
    let target = Uuid::from_u128(35);
    let address = address(ChatEntry::Around(target));
    let (view, ui, requests) = scenario(cx, &address);
    request(&requests, Load::Open(ChatEntry::Around(target))).finish(Err(Failure::MissingMessage));
    ui.run_until_parked();
    assert!(ui.read(|cx| matches!(view.read(cx).state, State::Failed(Failure::MissingMessage))));
    click(ui, "history-latest");
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            20..80,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    let last = Uuid::from_u128(79);
    assert!(
        ui.read(|cx| view.read(cx).viewport.y(last).is_some()),
        "Хвост сразу виден"
    );
    let new = Uuid::from_u128(80);
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageCreated {
            scope: address.route.scope,
            message_id: new,
        },
    );
    answer(
        request(&requests, Load::Read(41)),
        window(
            address.route.scope,
            20..81,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    assert!(
        ui.read(|cx| view.read(cx).viewport.y(new).is_some()),
        "Новое сообщение видно у хвоста"
    );
}

/// Показывает подтверждённый кэш до сети и убирает временную строку при подтверждении UUID.
#[gpui::test]
fn cached_tail_refreshes_and_deduplicates_outbox(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollWheelEvent, point};

    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let pending = request(&requests, Load::Open(ChatEntry::Latest));
    assert!(ui.debug_bounds("history-background-loading").is_none());
    let own = OutboxEntry {
        snapshot: PreparedSend {
            canonical_id: Uuid::from_u128(600),
            public_id: Uuid::from_u128(80),
            stream_id: address.route.scope.stream_id,
            topic_id: Uuid::from_u128(1001),
            body: workspace_core::storage::PreparedSendBody::Markdown("Тестовое исходящее".into()),
        },
        status: DeliveryStatus::Unknown,
    };
    pending
        .cache
        .send(Snapshot {
            sent: Vec::new(),
            first_unread: None,
            unread_checked: false,
            media_access: None,
            window: window(
                address.route.scope,
                20..80,
                HistoryEdge::End,
                HistoryEdge::End,
            ),
            outbox: Some(vec![own.clone()]),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать кэш"));
    ui.run_until_parked();
    assert!(
        ui.read(|cx| view.read(cx).viewport.y(own.snapshot.public_id).is_some()),
        "Очередь видна ещё до ответа сервера"
    );
    let loading = ui
        .debug_bounds("history-background-loading")
        .expect("Кэш уже виден, сверка ещё идёт");
    let frame = ui.debug_bounds("conversation-history-focus").unwrap();
    ui.update(|_, app| {
        assert!(Preferences::animations_enabled(app));
        Preferences::set_animations_enabled(app, false).unwrap();
    });
    ui.run_until_parked();
    assert!(!ui.read(|app| Preferences::animations_enabled(app)));
    assert_eq!(
        ui.debug_bounds("history-background-loading"),
        Some(loading),
        "При выключении анимаций плашка сохраняет своё место до ответа"
    );
    assert_eq!(ui.debug_bounds("conversation-history-focus"), Some(frame));
    let at_tail = ui.read(|app| view.read(app).viewport.at_tail());
    assert!(at_tail);
    ui.simulate_event(ScrollWheelEvent {
        position: loading.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(130.))),
        ..Default::default()
    });
    ui.run_until_parked();
    let (anchor, y) = ui.read(|app| {
        let view = view.read(app);
        assert!(!view.viewport.at_tail(), "Плашка пропускает прокрутку");
        let anchor = view.viewport.saved_anchor().unwrap().id;
        (anchor, view.tested_message_window_y(anchor).unwrap())
    });
    pending
        .response
        .send(ConversationReply {
            address: pending.address,
            value: Ok(Some(Snapshot {
                sent: Vec::new(),
                first_unread: None,
                unread_checked: false,
                media_access: None,
                window: window(
                    address.route.scope,
                    20..81,
                    HistoryEdge::End,
                    HistoryEdge::End,
                ),
                outbox: Some(vec![own]),
            })),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать сервер"));
    ui.run_until_parked();
    assert_eq!(ui.debug_bounds("conversation-history-focus"), Some(frame));
    ui.read(|cx| {
        let view = view.read(cx);
        assert!(
            !view.has_background_history_load(),
            "После ответа больше нет фоновой загрузки, которая показывает плашку"
        );
        assert_eq!(
            view.viewport.list().item_count(),
            61,
            "После совпадения UUID остаётся одна строка"
        );
        assert!((view.tested_message_window_y(anchor).unwrap() - y).abs() <= px(1.));
    });
}

/// Удерживает позицию при смене ID кэшированного окна и ошибке фоновой сверки.
#[gpui::test]
fn cached_refresh_keeps_the_anchor_after_leaving_the_tail(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let scope = address.route.scope;
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(scope, 20..80, HistoryEdge::End, HistoryEdge::End),
        ui,
    );

    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageCreated {
            scope,
            message_id: Uuid::from_u128(81),
        },
    );
    let read = request(&requests, Load::Read(41));
    assert!(ui.debug_bounds("history-background-loading").is_none());
    answer(
        read,
        window(scope, 20..80, HistoryEdge::End, HistoryEdge::Unchecked),
        ui,
    );
    let pending = request(&requests, Load::Open(ChatEntry::Latest));
    assert!(ui.debug_bounds("history-background-loading").is_some());
    scroll_history(ui, 260.);
    let (anchor, before) = ui.read(|app| {
        let view = view.read(app);
        assert!(!view.viewport.at_tail());
        let id = view.viewport.saved_anchor().unwrap().id;
        (id, view.tested_message_window_y(id).unwrap())
    });

    let mut fresh_cache = window(scope, 21..82, HistoryEdge::End, HistoryEdge::End);
    fresh_cache.id = 42;
    pending
        .cache
        .send(Snapshot {
            sent: Vec::new(),
            first_unread: None,
            unread_checked: false,
            window: fresh_cache,
            media_access: None,
            outbox: Some(Vec::new()),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать кэш"));
    ui.run_until_parked();
    ui.read(|app| {
        let view = view.read(app);
        assert!(matches!(&view.state, State::Ready(history) if history.id == 42));
        assert!(view.has_background_history_load());
        assert!((view.tested_message_window_y(anchor).unwrap() - before).abs() <= px(1.));
    });

    pending
        .response
        .send(ConversationReply {
            address: pending.address,
            value: Err(Failure::Unavailable),
        })
        .unwrap_or_else(|_| panic!("Экран перестал ждать сервер"));
    ui.run_until_parked();
    assert!(ui.debug_bounds("history-retry").is_some());
    ui.read(|app| {
        let view = view.read(app);
        assert!(matches!(&view.state, State::Ready(history) if history.id == 42));
        assert!(!view.has_background_history_load());
        assert!((view.tested_message_window_y(anchor).unwrap() - before).abs() <= px(1.));
    });
}

/// Заполняет короткий хвост без жеста и удерживает последнее сообщение у нижнего края.
#[gpui::test]
fn short_tail_prefetch_fills_the_conversation_without_moving_the_last_row(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let scope = address.route.scope;
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            scope,
            80..83,
            HistoryEdge::More("older".into()),
            HistoryEdge::End,
        ),
        ui,
    );
    let last = Uuid::from_u128(82);
    let before = ui.read(|app| view.read(app).tested_message_window_y(last).unwrap());
    answer(
        request(&requests, Load::Extend(41, HistoryDirection::Older)),
        window(
            scope,
            30..83,
            HistoryEdge::More("older-again".into()),
            HistoryEdge::End,
        ),
        ui,
    );
    let after = ui.read(|app| view.read(app).tested_message_window_y(last).unwrap());
    assert!(
        (after - before).abs() <= px(1.),
        "Хвост: {before:?} → {after:?}"
    );
    assert!(requests.try_recv().is_err(), "Окно уже заполнено");
}

/// Потеря подтверждённого хвоста не перемещает того, кто читает старые сообщения.
#[gpui::test]
fn losing_latest_edge_does_not_move_a_history_reader(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        window(
            address.route.scope,
            20..80,
            HistoryEdge::End,
            HistoryEdge::End,
        ),
        ui,
    );
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.viewport.list().scroll_to(gpui::ListOffset {
                item_ix: 3,
                offset_in_item: px(11.),
            });
            cx.notify();
        });
    });
    ui.run_until_parked();
    let anchor = Uuid::from_u128(23);
    let before = ui.read(|app| {
        let view = view.read(app);
        assert!(!view.viewport.at_tail());
        view.viewport.y(anchor).unwrap()
    });
    sync(
        &view,
        ui,
        &address,
        SyncChange::HistoryMessageCreated {
            scope: address.route.scope,
            message_id: Uuid::from_u128(80),
        },
    );
    answer(
        request(&requests, Load::Read(41)),
        window(
            address.route.scope,
            20..80,
            HistoryEdge::End,
            HistoryEdge::Unchecked,
        ),
        ui,
    );
    assert!(
        requests.try_recv().is_err(),
        "Чтение истории не запрашивает хвост автоматически"
    );
    let after = ui.read(|app| view.read(app).viewport.y(anchor).unwrap());
    assert!(
        (before - after).abs() <= 1.,
        "Позиция опоры: {before} → {after}"
    );
}

impl Conversation {
    /// Проверяет, была ли строка измерена в последнем кадре тестового окна.
    pub(in crate::gpui_client) fn message_visible_for_test(&self, id: Uuid) -> bool {
        self.viewport.y(id).is_some()
    }
}

/// Измеряет первую отрисовку опоры, когда синхронизация приносит короткую версию её текста.
#[gpui::test]
fn edit_keeps_a_surviving_text_line_on_the_first_frame(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    let anchor = Uuid::from_u128(52);
    let address = address(ChatEntry::Around(anchor));
    let intro = "Короткое вступление";
    let setup: String = (0..15).map(|i| format!("Предисловие {i}\n")).collect();
    let previous = "Предыдущая строка";
    let visible = "Читаемая строка";
    let next = "Соседняя строка";
    let body = format!("{intro}\n{setup}{previous}\n{visible}\n{next}\nЗаключение");
    let paragraph = format!(
        "{}Середина абзаца {}.",
        "Начало длинного абзаца. ".repeat(12),
        "Продолжение длинного абзаца. ".repeat(4)
    );
    let wrapped = format!("{intro}\n{setup}{paragraph}");
    let spaced = format!("{visible}{}{next}", " ".repeat(200));
    let cases = [
        (
            "удалили строки выше",
            body.clone(),
            visible,
            format!("{intro}\n{visible}\n{next}"),
            visible,
        ),
        (
            "сосед ниже",
            body.clone(),
            visible,
            format!("{intro}\n{next}\nЗаключение"),
            next,
        ),
        (
            "при равном расстоянии сосед ниже",
            body.clone(),
            visible,
            format!("{intro}\n{previous}\n{next}"),
            next,
        ),
        (
            "сосед выше",
            body,
            visible,
            format!("{intro}\n{previous}\nЗаключение"),
            previous,
        ),
        (
            "перенос по ширине",
            wrapped,
            "Середина абзаца",
            format!("{intro}\n{paragraph}"),
            "Середина абзаца",
        ),
        (
            "серия пробелов в видимой строке",
            format!("{intro}\n{setup}{previous}\n{spaced}\nЗаключение"),
            next,
            format!("{intro}\n{spaced}\nЗаключение"),
            next,
        ),
    ];
    // Маркер ищем в показанном тексте, где пробелы могли схлопнуться.
    let marker_y = move |viewport: &Viewport, marker: &str| {
        let layout = viewport.tested_text_layout(anchor)?;
        let byte = layout.text().find(marker)? + marker.chars().next()?.len_utf8();
        layout.position_for_index(byte).map(|point| point.y)
    };
    for (step, body, marker, shortened, expected) in cases {
        let (view, ui, requests) = scenario(cx, &address);
        let mut original = window(
            address.route.scope,
            52..80,
            HistoryEdge::End,
            HistoryEdge::End,
        );
        original.messages[0].body = MessageBody::Markdown(body);
        answer(
            request(&requests, Load::Open(ChatEntry::Around(anchor))),
            original.clone(),
            ui,
        );

        let (line_y, top) = ui.read(|app| {
            let viewport = &view.read(app).viewport;
            (
                marker_y(viewport, marker).unwrap(),
                viewport.list().viewport_bounds().top(),
            )
        });
        // Начинаем читать чуть ниже верхней границы строки, которую потом может удалить правка.
        let (before, old_offset) = ui.update(|window, app| {
            view.update(app, |view, cx| {
                view.viewport.list().scroll_by(line_y - top + px(3.));
                cx.notify();
            });
            window.refresh();
            window.draw(app).clear();
            let viewport = &view.read(app).viewport;
            (
                marker_y(viewport, marker).unwrap(),
                viewport.list().logical_scroll_top().offset_in_item,
            )
        });
        assert!((before - top + px(3.)).abs() <= px(1.));
        assert_eq!(
            ui.read(|app| view.read(app).viewport.saved_anchor().unwrap().id),
            anchor
        );

        original.messages[0].body = MessageBody::Markdown(shortened.clone());
        sync(
            &view,
            ui,
            &address,
            SyncChange::HistoryMessageChanged { message_id: anchor },
        );
        let response = request(&requests, Load::Read(original.id));

        let captured = Rc::new(Cell::new(None));
        let capture = captured.clone();
        let subscription = ui.update(|window, app| {
            window.observe(&view, app, move |view, window, app| {
                if capture.get().is_none()
                    && matches!(&view.read(app).state, State::Ready(history)
                        if history.messages[0].body.markdown() == Some(shortened.as_str()))
                {
                    window.refresh();
                    window.draw(app).clear();
                    let viewport = &view.read(app).viewport;
                    capture.set(Some((
                        marker_y(viewport, expected),
                        viewport.tested_bounds(anchor),
                    )));
                }
            })
        });
        answer(response, original, ui);
        drop(subscription);

        let (first, bounds) = captured.get().expect("Рабочий экран принял правку");
        let delta = first.map(|y| f32::from(y - before));
        eprintln!(
            "history_edit anchor_uuid={anchor} step={step} before_y_px={} first_frame_y_px={:?} delta_px={delta:?}",
            f32::from(before),
            first.map(f32::from)
        );
        let first = first.expect("Строка текста должна быть в первом кадре");
        assert!(
            (first - before).abs() <= px(1.),
            "{expected}: {before:?} → {first:?}"
        );
        let bounds = bounds.unwrap();
        assert!(bounds.bottom() > top);
        assert!(bounds.size.height < old_offset);
        let settled = ui.read(|app| marker_y(&view.read(app).viewport, expected).unwrap());
        assert!((settled - first).abs() <= px(1.));
    }
}

/// Проверяет разворот, когда порог нового края достигнут до прихода старого ответа.
#[gpui::test]
fn reversed_scroll_prefetches_after_the_pending_page(cx: &mut TestAppContext) {
    check_reversed_scroll(cx, true);
}

/// Проверяет разворот, когда до порога ещё далеко в момент вставки старой страницы.
#[gpui::test]
fn reversed_scroll_waits_until_the_new_edge_is_near(cx: &mut TestAppContext) {
    check_reversed_scroll(cx, false);
}

/// Удерживает старый ответ и сверяет опору в первом кадре после разворота.
fn check_reversed_scroll(cx: &mut TestAppContext, near_newer: bool) {
    use std::{cell::Cell, rc::Rc};

    use gpui::{ScrollDelta, ScrollWheelEvent, point};

    let address = address(ChatEntry::Around(Uuid::from_u128(80)));
    let (view, ui, requests) = scenario(cx, &address);
    answer(
        request(&requests, Load::Open(address.route.entry)),
        reading(&address, 51..111),
        ui,
    );
    assert!(
        requests.try_recv().is_err(),
        "Длинное окно заполняет список"
    );
    let distance = |ui: &VisualTestContext, direction| {
        ui.read(|app| {
            let viewport = &view.read(app).viewport;
            (
                viewport.distance_to_edge(direction),
                viewport.list().viewport_bounds().size.height,
            )
        })
    };
    let scroll = |ui: &mut VisualTestContext, delta| {
        let center = ui
            .debug_bounds("conversation-history-focus")
            .unwrap()
            .center();
        ui.simulate_event(ScrollWheelEvent {
            position: center,
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        });
    };
    let approach = |ui: &mut VisualTestContext, direction, delta| {
        (0..100)
            .find_map(|_| {
                let (ahead, height) = distance(ui, direction);
                if ahead <= height {
                    Some(ahead)
                } else {
                    scroll(ui, delta);
                    None
                }
            })
            .unwrap_or_else(|| panic!("Не дошли до порога {direction:?}"))
    };
    let older_ahead = approach(ui, HistoryDirection::Older, 80.);
    assert!(older_ahead > px(0.), "Старые сообщения запрошены до края");
    let old_page = request(&requests, Load::Extend(41, HistoryDirection::Older));
    assert!(ui.debug_bounds("history-background-loading").is_some());

    let old_anchor = ui.read(|app| view.read(app).viewport.saved_anchor().unwrap().id);
    assert!(distance(ui, HistoryDirection::Newer).0 > distance(ui, HistoryDirection::Newer).1);
    if near_newer {
        assert!(
            approach(ui, HistoryDirection::Newer, -80.) > px(0.),
            "Нижний край ещё не достигнут"
        );
    } else {
        scroll(ui, -240.);
        let (ahead, height) = distance(ui, HistoryDirection::Newer);
        assert!(ahead > height, "Развернулись вдали от нижнего края");
    }
    assert!(
        requests.try_recv().is_err(),
        "Пока старый запрос в пути, второй запрос не запускается"
    );
    let (anchor, y_before, op_id) = ui.read(|app| {
        let chat = view.read(app);
        let id = chat.viewport.saved_anchor().unwrap().id;
        (
            id,
            chat.tested_message_window_y(id).unwrap(),
            chat.active.unwrap().id,
        )
    });
    assert_ne!(old_anchor, anchor, "Разворот действительно сменил опору");

    let captured = Rc::new(Cell::new(None));
    let frame = captured.clone();
    let subscription = ui.update(|window, app| {
        window.observe(&view, app, move |chat, window, app| {
            if frame.get().is_none()
                && matches!(&chat.read(app).state, State::Ready(history)
                    if history.messages.first().is_some_and(|row| row.id == Uuid::from_u128(1)))
            {
                window.refresh();
                window.draw(app).clear();
                let chat = chat.read(app);
                frame.set(Some((
                    chat.viewport.saved_anchor().map(|anchor| anchor.id),
                    chat.tested_message_window_y(anchor),
                )));
            }
        })
    });
    let mut extended = reading(&address, 1..111);
    extended.older = HistoryEdge::More("older-next".into());
    answer(old_page, extended, ui);
    drop(subscription);

    let (first_anchor, first_y) = captured.get().expect("Снимок старой страницы отрисован");
    assert_eq!(first_anchor, Some(anchor));
    let first_y = first_y.expect("Текущая опора видна в первом кадре");
    assert!(
        (first_y - y_before).abs() <= px(1.),
        "Опора {anchor}: {y_before:?} → {first_y:?}"
    );
    let settled_y = ui.read(|app| view.read(app).tested_message_window_y(anchor).unwrap());
    assert!((settled_y - y_before).abs() <= px(1.));
    if !near_newer {
        assert!(!ui.read(|app| view.read(app).has_background_history_load()));
        let (ahead, height) = distance(ui, HistoryDirection::Newer);
        assert!(ahead > height, "После вставки порог ещё не достигнут");
        assert!(
            requests.try_recv().is_err(),
            "Смена направления вдали от края не запускает запрос"
        );
        approach(ui, HistoryDirection::Newer, -80.);
    }
    let (ahead, height) = distance(ui, HistoryDirection::Newer);
    assert!(
        ahead > px(0.) && ahead <= height,
        "Новый запрос ушёл заранее"
    );
    let new_page = request(&requests, Load::Extend(41, HistoryDirection::Newer));
    assert!(ui.read(|app| view.read(app).has_background_history_load()));
    assert!(
        requests.try_recv().is_err(),
        "Запрос вниз отправлен один раз"
    );
    eprintln!(
        "history_reverse op_id={op_id} anchor_uuid={anchor} near_newer={near_newer} older_ahead_px={} newer_ahead_px={} y_before_px={} y_first_frame_px={} delta_px={}",
        f32::from(older_ahead),
        f32::from(ahead),
        f32::from(y_before),
        f32::from(first_y),
        f32::from(first_y - y_before),
    );

    let (next_anchor, before_new_page) = ui.read(|app| {
        let chat = view.read(app);
        let id = chat.viewport.saved_anchor().unwrap().id;
        (id, chat.tested_message_window_y(id).unwrap())
    });
    let mut final_page = reading(&address, 1..161);
    final_page.older = HistoryEdge::More("older-next".into());
    final_page.newer = HistoryEdge::End;
    answer(new_page, final_page, ui);
    assert!(!ui.read(|app| view.read(app).has_background_history_load()));
    assert!(requests.try_recv().is_err());
    let after = ui.read(|app| view.read(app).tested_message_window_y(next_anchor).unwrap());
    assert!((after - before_new_page).abs() <= px(1.));
}

/// Проверяет вход в комнату из входящей карточки в рабочей истории.
#[cfg(feature = "livekit-calls")]
#[gpui::test]
fn incoming_workspace_call_opens_exact_meeting(cx: &mut TestAppContext) {
    let address = address(ChatEntry::Latest);
    let (view, ui, requests) = scenario(cx, &address);
    let (tx, rx) = mpsc::channel();
    let _subscription = ui.update(|_, app| {
        app.subscribe(
            &view,
            move |_, event: &super::super::conversation::OpenWorkspaceCall, _| {
                tx.send((event.address.clone(), event.message, event.meet))
                    .unwrap();
            },
        )
    });
    let mut snapshot = window(
        address.route.scope,
        1..2,
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let meet = Uuid::from_u128(77);
    snapshot.messages[0].body = MessageBody::Call(meet);
    answer(
        request(&requests, Load::Open(ChatEntry::Latest)),
        snapshot,
        ui,
    );
    click(
        ui,
        "workspace-call-join-00000000-0000-0000-0000-000000000001",
    );
    let (actual_address, message, actual_meet) =
        rx.try_recv().expect("Кнопка отправила запрос входа");
    assert_eq!(actual_address, address);
    assert_eq!(message, Uuid::from_u128(1));
    assert_eq!(actual_meet, meet);
}

/// Проверяет хвост и положение поверхностей в настоящем списке истории.
fn check_bubble_tails(cx: &mut TestAppContext, own: bool, call_last: bool, single: bool) {
    let address = address(ChatEntry::Latest);
    let (_view, ui, requests) = scenario(cx, &address);
    let mut page = window(
        address.route.scope,
        90..if single { 91 } else { 92 },
        HistoryEdge::End,
        HistoryEdge::End,
    );
    let author = if own {
        address.route.owner.user_id.parse().unwrap()
    } else {
        Uuid::from_u128(910)
    };
    for message in &mut page.messages {
        message.metadata.author_id = Some(author);
    }
    let call_index = if single || !call_last { 0 } else { 1 };
    let has_call = !single || call_last;
    if has_call {
        page.messages[call_index].body = MessageBody::Call(Uuid::from_u128(99));
    }
    answer(request(&requests, Load::Open(ChatEntry::Latest)), page, ui);
    ui.run_until_parked();

    let call = ui.debug_bounds("history-workspace-call-card");
    assert_eq!(call.is_some(), has_call);
    let message = ui.debug_bounds("message-bubble-surface");
    let tail = ui
        .debug_bounds("message-bubble-tail")
        .expect("Хвост последнего сообщения");
    let surface = if call_last {
        call.unwrap()
    } else {
        message.unwrap()
    };
    assert_eq!(tail.bottom(), surface.bottom());
    if own {
        assert_eq!(tail.right(), surface.right() + px(8.));
    } else {
        assert_eq!(tail.left(), surface.left() - px(8.));
        let last = Uuid::from_u128(if single { 90 } else { 91 });
        let selector = format!("history-avatar-{last}");
        let avatar = ui
            .debug_bounds(Box::leak(selector.into_boxed_str()))
            .expect("Аватар в конце группы");
        assert_eq!(surface.left(), avatar.right() + px(8.));
        assert!(tail.left() >= avatar.right());
    }
    if !single {
        let call = call.unwrap();
        let message = message.unwrap();
        if own {
            assert_eq!(call.right(), message.right(), "Правые края совпадают");
        } else {
            assert_eq!(call.left(), message.left(), "Левые края совпадают");
        }
        let first = Uuid::from_u128(90);
        let selector = format!("history-avatar-{first}");
        assert!(
            ui.debug_bounds(Box::leak(selector.into_boxed_str()))
                .is_none()
        );
    }
}

/// Входящие и исходящие карточки сохраняют край при смене места в группе.
#[gpui::test]
fn message_and_call_tails_keep_group_alignment(cx: &mut TestAppContext) {
    for own in [false, true] {
        for call_last in [false, true] {
            check_bubble_tails(cx, own, call_last, false);
        }
        for call in [false, true] {
            check_bubble_tails(cx, own, call, true);
        }
    }
}
