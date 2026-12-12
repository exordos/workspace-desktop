//! Проверяет личную отметку через меню истории, список активности и локальные HTTPS и WSS.

use super::*;

const MESSAGE_TEXT: &str = "Личная отметка сообщения";
const PLACEMENT: &str = "10000000-0000-4000-8000-000000000075";
const MESSAGE: &str = "history-message-10000000-0000-4000-8000-000000000075";
const ACTIVITY_ROW: &str = "activity-message-10000000-0000-4000-8000-000000000075";
const BADGE: &str = "history-message-star";
const STAR: &str = "history-star-message";
const UNSTAR: &str = "history-unstar-message";

/// Хранит серверную проекцию отметки только для владельца тестового входа.
pub(super) struct Fixture {
    starred: AtomicBool,                                // Личная отметка размещения.
    calls: Mutex<Vec<bool>>,                            // Состояния, запрошенные через HTTPS.
    marked_reads: AtomicUsize,                          // Чтения списка «Отмеченные».
    epoch_version: AtomicUsize,                         // Версия последнего доставленного события.
    release_failure: tokio::sync::Notify, // Первый POST задерживается до повторного клика.
    pub(super) live: broadcast::Sender<RecoverySignal>, // События только сокета владельца.
}

impl Default for Fixture {
    /// Начинает историю без звезды с готовой эпохой версии 1.
    fn default() -> Self {
        Self {
            starred: AtomicBool::new(false),
            calls: Mutex::default(),
            marked_reads: AtomicUsize::new(0),
            epoch_version: AtomicUsize::new(1),
            release_failure: tokio::sync::Notify::new(),
            live: broadcast::channel(8).0,
        }
    }
}

impl Fixture {
    /// Перехватывает чтения одной лички, список отметок и команды над сообщениями.
    pub(super) fn handles(&self, request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        (path == MESSAGES
            && request.method() == Method::GET
            && (query_value(request, "stream_uuid") == Some(STREAM)
                || query_value(request, "starred") == Some("true")))
            || path == format!("{MESSAGES}{PLACEMENT}")
            || (path.starts_with(MESSAGES)
                && (path.ends_with("/actions/star/invoke")
                    || path.ends_with("/actions/unstar/invoke")))
    }

    /// Проверяет пустой POST по публичному UUID и моделирует временный отказ первого запроса.
    pub(super) async fn response(
        &self,
        request: Request<Incoming>,
        user: &str,
        peer: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(user, USER);
        let path = request.uri().path();
        if path == MESSAGES {
            if query_value(&request, "starred") == Some("true") {
                self.marked_reads.fetch_add(1, Ordering::SeqCst);
                let items = if self.starred.load(Ordering::SeqCst) {
                    vec![self.row(peer)]
                } else {
                    Vec::new()
                };
                return json_response(StatusCode::OK, json!(items));
            }
            // У единственной строки нет соседей. Переход вокруг неё читает сам оригинал отдельно.
            if let Some(marker) = query_value(&request, "page_marker") {
                assert_eq!(marker, PLACEMENT);
                return json_response(StatusCode::OK, json!([]));
            }
            return json_response(StatusCode::OK, json!([self.row(peer)]));
        }
        if path == format!("{MESSAGES}{PLACEMENT}") {
            assert_eq!(request.method(), Method::GET);
            return json_response(StatusCode::OK, self.row(peer));
        }

        let starred = path == format!("{MESSAGES}{PLACEMENT}/actions/star/invoke");
        assert!(
            starred || path == format!("{MESSAGES}{PLACEMENT}/actions/unstar/invoke"),
            "POST должен адресовать публичный UUID размещения",
        );
        assert_eq!(request.method(), Method::POST);
        assert!(
            request
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty()
        );
        let first = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(starred);
            calls.len() == 1
        };
        if first {
            self.release_failure.notified().await;
            return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
        }

        // Доставка outbox может отставать. Проверяем, что сам ответ POST меняет значок.
        self.starred.store(starred, Ordering::SeqCst);
        let mut receipt = self.row(peer);
        receipt["payload"]["content"] = json!("Устаревший текст из квитанции");
        json_response(StatusCode::OK, receipt)
    }

    /// Возвращает исходный текст сообщения и текущий личный признак.
    fn row(&self, peer: &str) -> Value {
        json!({
            "uuid": PLACEMENT, "stream_uuid": STREAM, "topic_uuid": TOPIC,
            "project_id": PROJECT, "user_uuid": USER, "author_uuid": peer,
            "created_at": "2026-11-17T10:00:00Z", "read": true, "mentioned": false,
            "payload": {"kind": "markdown", "content": MESSAGE_TEXT},
            "starred": self.starred.load(Ordering::SeqCst),
        })
    }

    /// Обновляет личную проекцию и сообщает о фактической смене флага только владельцу.
    fn set_starred(&self, starred: bool, peer: &str) {
        if self.starred.swap(starred, Ordering::SeqCst) == starred {
            return;
        }
        let version = self.epoch_version.fetch_add(1, Ordering::SeqCst) + 1;
        let mut row = self.row(peer);
        row["kind"] = json!("message.updated");
        let event = json!({
            "schema_version": 1, "uuid": Uuid::new_v4(),
            "epoch_generation": "local", "epoch_version": version,
            "project_id": PROJECT, "user_uuid": USER,
            "object_type": "message", "action": "updated", "payload": row,
        });
        assert!(self.live.send(RecoverySignal::Event(event)).is_ok());
    }
}

/// Дожидается нового кадра, прежде чем читать границы элементов в GPUI.
fn drawn(ui: &mut VisualTestContext, selector: &'static str) -> bool {
    ui.update(|window, app| window.draw(app).clear());
    ui.debug_bounds(selector).is_some()
}

/// Повторяет отметку после отказа, открывает оригинал и обновляет открытый список по WSS.
#[gpui::test]
fn message_star_round_trips_from_history_menu_to_marked_activity(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        stars: Some(Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.stars.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let clock = cx.background_executor.clone();
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    let id = PLACEMENT.parse().unwrap();
    let message_starred = |ui: &VisualTestContext, starred| {
        ui.read(|app| {
            client
                .read(app)
                .conversation
                .as_ref()
                .is_some_and(|view| view.read(app).tested_message_starred(id) == Some(starred))
        })
    };
    let marked_contains = |ui: &VisualTestContext, contains| {
        ui.read(|app| {
            client
                .read(app)
                .activity_messages
                .read(app)
                .tested_marked_contains(id)
                == Some(contains)
        })
    };
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "личка доступна и WSS готов", |ui| {
        server.state.ready.load(Ordering::SeqCst) > 0 && drawn(ui, CHAT_ROW)
    });
    click(ui, CHAT_ROW);
    until(ui, "видно исходное сообщение", |ui| {
        drawn(ui, MESSAGE)
    });
    assert!(!drawn(ui, BADGE));
    open_history_context_menu(ui, MESSAGE);
    until(
        ui,
        "в меню доступна постановка отметки",
        |ui| drawn(ui, STAR),
    );
    click(ui, STAR);
    until(
        ui,
        "первый POST задержан сервером",
        |_| fixture.calls.lock().unwrap().len() == 1,
    );

    open_history_context_menu(ui, MESSAGE);
    if drawn(ui, STAR) {
        click(ui, STAR);
    }
    assert_eq!(*fixture.calls.lock().unwrap(), [true]);
    fixture.release_failure.notify_one();
    // Закрываем повторно открытое меню, чтобы следующий клик использовал новое состояние.
    ui.simulate_keystrokes("escape");
    until(ui, "сбой показан в истории", |ui| {
        drawn(ui, "history-star-error")
    });
    assert!(!drawn(ui, BADGE));

    open_history_context_menu(ui, MESSAGE);
    until(
        ui,
        "после отказа можно повторить отметку",
        |ui| drawn(ui, STAR),
    );
    click(ui, STAR);
    until(
        ui,
        "звезда появилась у исходного сообщения",
        |ui| message_starred(ui, true) && drawn(ui, BADGE),
    );
    assert_eq!(*fixture.calls.lock().unwrap(), [true, true]);

    open_history_context_menu(ui, MESSAGE);
    let copy = "history-copy-message";
    until(
        ui,
        "видно действие копирования исходного текста",
        |ui| drawn(ui, copy),
    );
    click(ui, copy);
    assert_eq!(
        ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()))
            .as_deref(),
        Some(MESSAGE_TEXT),
    );

    click(ui, "activity-marked");
    until(
        ui,
        "тот же публичный UUID появился в списке",
        |ui| marked_contains(ui, true) && drawn(ui, ACTIVITY_ROW),
    );
    click(ui, ACTIVITY_ROW);
    until(
        ui,
        "из списка открыта история вокруг исходного UUID",
        |ui| {
            message_starred(ui, true)
                && drawn(ui, MESSAGE)
                && ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .conversation()
                        .is_some_and(|address| {
                            address.route.entry
                                == crate::gpui_client::contracts::ChatEntry::Around(id)
                        })
                })
        },
    );
    assert!(drawn(ui, BADGE));

    open_history_context_menu(ui, MESSAGE);
    until(ui, "в меню доступно снятие отметки", |ui| drawn(ui, UNSTAR));
    click(ui, UNSTAR);
    until(
        ui,
        "сервер принял POST снятия звезды",
        |_| fixture.calls.lock().unwrap().as_slice() == [true, true, false],
    );
    // Отсутствие элемента читаем по текущей модели. GPUI сохраняет старые debug_bounds.
    until(
        ui,
        "звезда исчезла с сообщения после POST",
        |ui| message_starred(ui, false),
    );

    let reads = fixture.marked_reads.load(Ordering::SeqCst);
    click(ui, "activity-marked");
    until(
        ui,
        "список перечитан и снятой отметки больше нет",
        |ui| fixture.marked_reads.load(Ordering::SeqCst) > reads && marked_contains(ui, false),
    );

    let reads = fixture.marked_reads.load(Ordering::SeqCst);
    fixture.set_starred(true, PEER);
    until(
        ui,
        "личное WSS-событие обновило открытый список",
        |ui| {
            clock.advance_clock(Duration::from_millis(350));
            fixture.marked_reads.load(Ordering::SeqCst) > reads
                && marked_contains(ui, true)
                && drawn(ui, ACTIVITY_ROW)
        },
    );
    assert_eq!(*fixture.calls.lock().unwrap(), [true, true, false]);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
