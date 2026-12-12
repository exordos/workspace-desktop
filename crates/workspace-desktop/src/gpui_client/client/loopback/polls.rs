//! Проверяет создание опроса через редактор, HTTPS-квитанцию и повтор того же сообщения по WSS.

use super::*;

const ACTION: &str = "composer-create-poll";
const DIALOG: &str = "composer-poll-dialog";
const SUBMIT: &str = "composer-poll-submit";
const CANCEL: &str = "composer-poll-cancel";
const INVALID: &str = "composer-poll-invalid";
const SEND_FAILED: &str = "composer-poll-send-failed";
const QUESTION: &str = "Когда созвонимся?";
const FIRST: &str = "Утром";
const SECOND: &str = "Вечером";

/// Принимает две попытки одного опроса и публикует событие только по команде теста.
pub(super) struct Fixture {
    attempts: Mutex<Vec<Bytes>>, // Тела HTTP-запросов в порядке приёма, включая отказ.
    reject_after: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает первую попытку до проверки формы.
    confirmed: Mutex<Option<Value>>, // Единственная принятая строка, которую сервер вернул с 201.
    pub(super) live: broadcast::Sender<RecoverySignal>, // События для штатного WSS-подключения.
}

impl Fixture {
    /// Готовит сервер, который сначала откажет, а затем подтвердит исходный снимок.
    fn new(reject_after: oneshot::Receiver<()>) -> Self {
        Self {
            attempts: Mutex::default(),
            reject_after: Mutex::new(Some(reject_after)),
            confirmed: Mutex::default(),
            live: broadcast::channel(16).0,
        }
    }

    /// Проверяет тело POST и отдаёт подтверждённое сообщение в формате backend 3.4.2.
    pub(super) async fn accept(
        &self,
        request: Request<Incoming>,
        user: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(user, USER);
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["stream_uuid"], CHANNEL);
        assert_eq!(body["topic_uuid"], CHANNEL_TOPIC);
        let payload = &body["payload"];
        assert_eq!(payload["kind"], "poll");
        assert_eq!(payload["multiple_answers"], false);
        assert_eq!(payload["is_anonymous"], true);
        assert_eq!(payload["allow_revote"], false);
        assert_eq!(payload["results_visibility"], "always");
        assert_eq!(payload["allow_adding_options"], false);
        assert!(payload["closes_at"].is_null());
        let questions = payload["questions"].as_array().unwrap();
        assert_eq!(questions.len(), 1);
        let question = &questions[0];
        assert_eq!(question["text"], QUESTION);
        let options = question["options"].as_array().unwrap();
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["text"], FIRST);
        assert_eq!(options[1]["text"], SECOND);

        let delay = self.reject_after.lock().unwrap().take();
        self.attempts.lock().unwrap().push(bytes);
        if let Some(delay) = delay {
            delay.await.expect("тест разрешает первый отказ");
            return json_response(StatusCode::FORBIDDEN, json!({"error": "poll_forbidden"}));
        }

        let canonical = body["uuid"].as_str().unwrap();
        let public = Uuid::new_v5(&CHANNEL_TOPIC.parse().unwrap(), canonical.as_bytes());
        let mut row = topic_message(user, user, public, "2026-11-17T10:01:00Z", "");
        row["source_name"] = json!("native");
        row["is_own"] = json!(true);
        row["read"] = json!(true);
        row["payload"] = payload.clone();
        row["payload"]["closed_at"] = Value::Null;
        row["poll_state"] = json!({
            "revision": 1,
            "is_closed": false,
            "my_votes": [],
            "voter_count": 0,
            "questions": [{
                "question_uuid": question["uuid"],
                "voter_count": 0,
                "option_counts": {
                    (options[0]["uuid"].as_str().unwrap()): 0,
                    (options[1]["uuid"].as_str().unwrap()): 0
                }
            }]
        });
        assert!(
            self.confirmed
                .lock()
                .unwrap()
                .replace(row.clone())
                .is_none()
        );
        json_response(StatusCode::CREATED, row)
    }

    /// Возвращает принятую строку для HTTPS-истории и тестового события.
    pub(super) fn confirmed(&self) -> Option<Value> {
        self.confirmed.lock().unwrap().clone()
    }

    /// Передаёт то же сообщение по WSS после того, как UI уже принял квитанцию.
    fn publish_created(&self) {
        let mut row = self.confirmed().unwrap();
        row["kind"] = json!("message.created");
        let event = json!({
            "schema_version": 1, "uuid": Uuid::new_v4(),
            "epoch_generation": "local", "epoch_version": 2,
            "project_id": PROJECT, "user_uuid": USER,
            "object_type": "message", "action": "created", "payload": row
        });
        assert!(self.live.send(RecoverySignal::Event(event)).is_ok());
    }
}

/// Пустые и одинаковые ответы не уходят в сеть, повтор сохраняет снимок, а квитанция рисует один опрос.
#[gpui::test]
fn native_topic_poll_retries_the_same_request_and_renders_once(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release, reject_after) = oneshot::channel();
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        polls: Some(Fixture::new(reject_after)),
        ..Received::default()
    });
    let fixture = server.state.polls.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let owner = account.context.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1150.), px(900.)));
    until(
        ui,
        "нативный канал появился в каталоге",
        |ui| ui.debug_bounds(CHANNEL_CHEVRON).is_some(),
    );
    click(ui, CHANNEL_CHEVRON);
    until(
        ui,
        "в каталоге появилась точная тема",
        |ui| ui.debug_bounds(CHANNEL_TOPIC_ROW).is_some(),
    );
    click(ui, CHANNEL_TOPIC_ROW);
    until(
        ui,
        "проверенная тема показывает кнопку опроса",
        |ui| ui.debug_bounds(ACTION).is_some() && server.state.ready.load(Ordering::SeqCst) != 0,
    );

    click(ui, ACTION);
    until(
        ui,
        "кнопка композера открыла модальную форму",
        |ui| ui.debug_bounds(DIALOG).is_some(),
    );
    click(ui, SUBMIT);
    ui.run_until_parked();
    assert!(fixture.attempts.lock().unwrap().is_empty());

    click(ui, "composer-poll-question");
    ui.simulate_input(QUESTION);
    click(ui, "composer-poll-option-one");
    ui.simulate_input(FIRST);
    click(ui, "composer-poll-option-two");
    ui.simulate_input(FIRST);
    until(
        ui,
        "форма показывает ошибку одинаковых ответов",
        |ui| ui.debug_bounds(INVALID).is_some(),
    );
    click(ui, SUBMIT);
    ui.run_until_parked();
    assert!(fixture.attempts.lock().unwrap().is_empty());

    ui.update(|window, app| {
        window.draw(app).clear();
        app.write_to_clipboard(ClipboardItem::new_string(SECOND.into()));
    });
    click(ui, "composer-poll-option-two");
    ui.simulate_keystrokes("secondary-a secondary-v");
    // После правки меняется высота окна формы и координаты кнопки.
    ui.update(|window, app| window.draw(app).clear());
    click(ui, SUBMIT);
    until(
        ui,
        "локальный сервер удерживает ответ первого POST",
        |_| fixture.attempts.lock().unwrap().len() == 1,
    );
    click(ui, CANCEL);
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
    assert!(ui.debug_bounds("poll-bubble").is_none());

    release.send(()).unwrap();
    until(
        ui,
        "серверный отказ показан в открытой форме",
        |ui| {
            ui.debug_bounds(SEND_FAILED).is_some()
                && ui.read(|app| client.read(app).right_panel.read(app).has_modal())
        },
    );
    // Повтор сразу нажимает кнопку без нового ввода. Сервер сверяет все три значения.
    click(ui, SUBMIT);
    until(
        ui,
        "сервер принял повторный POST",
        |_| fixture.confirmed().is_some(),
    );
    let confirmed = fixture.confirmed().unwrap();
    let public_id: Uuid = confirmed["uuid"].as_str().unwrap().parse().unwrap();
    {
        let attempts = fixture.attempts.lock().unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(
            attempts[0], attempts[1],
            "повтор сохраняет канонический UUID и весь JSON"
        );
    }
    until(
        ui,
        "HTTP-квитанция закрыла форму и показала ровно одну карточку опроса",
        |ui| {
            ui.debug_bounds("poll-bubble").is_some()
                && ui.read(|app| {
                    let client = client.read(app);
                    !client.right_panel.read(app).has_modal()
                        && client.conversation.as_ref().is_some_and(|view| {
                            let view = view.read(app);
                            view.can_reveal_message(public_id)
                                && view.tested_history_row_count(public_id) == 1
                        })
                })
        },
    );

    fixture.publish_created();
    let storage = Storage::open(profile.path().join("messenger.sqlite3")).unwrap();
    until(
        ui,
        "журнал сохранил курсор события уже подтверждённого опроса",
        |_| {
            storage
                .cursor(&owner, SOURCE_ID)
                .unwrap()
                .is_some_and(|cursor| cursor.epoch_version == 2)
        },
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "экран переключился с темы на личку",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).address().route.scope.stream_id
                        == STREAM.parse::<Uuid>().unwrap()
                })
            })
        },
    );
    click(ui, CHANNEL_TOPIC_ROW);
    until(
        ui,
        "повторное открытие темы показывает одну подтверждённую карточку после события",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    let view = view.read(app);
                    view.can_reveal_message(public_id)
                        && view.tested_history_row_count(public_id) == 1
                })
            })
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
