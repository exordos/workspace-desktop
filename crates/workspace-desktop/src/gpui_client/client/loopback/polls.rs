//! Проверяет создание опроса, голосование и список голосовавших в теме через HTTPS и WSS.

use std::collections::VecDeque;

use super::*;

const ACTION: &str = "composer-create-poll";
const DIALOG: &str = "composer-poll-dialog";
const SUBMIT: &str = "composer-poll-submit";
const ADD_OPTION: &str = "composer-poll-add-option";
const THIRD_OPTION: &str = "composer-poll-option-3";
const FOURTH_OPTION: &str = "composer-poll-option-4";
const FIFTH_OPTION: &str = "composer-poll-option-5";
const REMOVE_THIRD: &str = "composer-poll-remove-option-3";
const REMOVE_FOURTH: &str = "composer-poll-remove-option-4";
const CANCEL: &str = "composer-poll-cancel";
const INVALID: &str = "composer-poll-invalid";
const SEND_FAILED: &str = "composer-poll-send-failed";
const QUESTION: &str = "Когда созвонимся?";
const FIRST: &str = "Утром";
const SECOND: &str = "Вечером";
const THIRD: &str = "В полдень";

/// Сохраняет опрос при первом POST, а квитанцию отправляет при повторе.
pub(super) struct Fixture {
    attempts: Mutex<Vec<Bytes>>, // Тела HTTP-запросов в порядке приёма, включая запрос с потерянной квитанцией.
    respond_after: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает первую попытку до проверки формы.
    confirmed: Mutex<Option<PublishedPoll>>, // Единственная строка опроса и выбор второго участника.
    vote_attempts: Mutex<Vec<(&'static str, Value)>>, // Тела POST голосования в порядке приёма.
    lost_revote_receipts: Mutex<VecDeque<Option<oneshot::Receiver<()>>>>, // По одному сбою на запрос. Some удерживает квитанцию.
    respond_to_author_after: Mutex<Option<oneshot::Receiver<()>>>, // Даёт доставить WSS раньше HTTP-квитанции автора.
    voter_requests: Mutex<Vec<(Uuid, Option<Uuid>)>>, // Вариант и курсор полученных запросов.
    voter_replies: Mutex<VecDeque<VotersReply>>,      // Ответы в порядке запросов.
    live: broadcast::Sender<RecoverySignal>,          // События для автора опроса.
    peer_live: broadcast::Sender<RecoverySignal>,     // События для второго участника.
}

/// Описывает ожидаемый GET и ответ локального сервера.
struct VotersReply {
    option: Uuid,                                        // Вариант в запросе.
    cursor: Option<Uuid>,                                // Исключающий курсор в запросе.
    page: Result<(Vec<Uuid>, Option<Uuid>), StatusCode>, // Строки и курсор ответа или HTTP-ошибка.
    release: Option<oneshot::Receiver<()>>,              // Задерживает ответ до разрешения теста.
}

/// Хранит счётчики и раздельный выбор двух читателей.
struct PublishedPoll {
    author_row: Value, // Общие результаты и собственный выбор автора.
    peer_votes: Value, // Собственный выбор второго участника.
}

impl PublishedPoll {
    /// Размещает опрос автора с нулевыми результатами.
    fn new(id: Uuid, payload: &Value) -> Self {
        let question = &payload["questions"][0];
        let counts: serde_json::Map<String, Value> = question["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| (option["uuid"].as_str().unwrap().to_owned(), json!(0)))
            .collect();
        let mut row = topic_message(USER, USER, id, "2026-11-17T10:01:00Z", "");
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
                "option_counts": counts
            }]
        });
        Self {
            author_row: row,
            peer_votes: json!([]),
        }
    }

    /// Подставляет данные запрошенного читателя в общую строку.
    fn for_reader(&self, user: &str) -> Value {
        let mut row = self.author_row.clone();
        if user == PEER {
            row["user_uuid"] = json!(PEER);
            row["is_own"] = json!(false);
            row["poll_state"]["my_votes"] = self.peer_votes.clone();
        }
        row
    }

    /// Устанавливает выбор читателя и пересчитывает общий результат при изменении.
    fn set_vote(&mut self, user: &str, question: &Value, option: &Value, selected: bool) {
        let state = &mut self.author_row["poll_state"];
        let votes = if user == USER {
            &mut state["my_votes"]
        } else {
            &mut self.peer_votes
        };
        let next = if selected {
            json!([{"question_uuid": question, "option_uuids": [option]}])
        } else if &votes[0]["option_uuids"][0] == option {
            json!([])
        } else {
            return;
        };
        if *votes == next {
            return;
        }
        *votes = next;
        let author = state["my_votes"][0]["option_uuids"][0]
            .as_str()
            .map(str::to_owned);
        let peer = self.peer_votes[0]["option_uuids"][0].as_str();
        let count = u64::from(author.is_some()) + u64::from(peer.is_some());
        state["revision"] = json!(state["revision"].as_u64().unwrap() + 1);
        state["voter_count"] = json!(count);
        state["questions"][0]["voter_count"] = json!(count);
        for (id, value) in state["questions"][0]["option_counts"]
            .as_object_mut()
            .unwrap()
        {
            *value = json!(u64::from(author.as_deref() == Some(id)) + u64::from(peer == Some(id)));
        }
    }
}

impl Fixture {
    /// Готовит отдельные потоки событий и заданные задержки HTTP-ответов.
    fn new(
        respond_after: Option<oneshot::Receiver<()>>,
        respond_to_author_after: Option<oneshot::Receiver<()>>,
    ) -> Self {
        Self {
            attempts: Mutex::default(),
            respond_after: Mutex::new(respond_after),
            confirmed: Mutex::default(),
            vote_attempts: Mutex::default(),
            lost_revote_receipts: Mutex::default(),
            respond_to_author_after: Mutex::new(respond_to_author_after),
            voter_requests: Mutex::default(),
            voter_replies: Mutex::default(),
            live: broadcast::channel(16).0,
            peer_live: broadcast::channel(16).0,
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
        assert_eq!(options.len(), 3);
        assert_eq!(options[0]["text"], FIRST);
        assert_eq!(options[1]["text"], SECOND);
        assert_eq!(options[2]["text"], THIRD);

        let delay = self.respond_after.lock().unwrap().take();
        self.attempts.lock().unwrap().push(bytes);
        if let Some(row) = self.for_reader(USER) {
            return json_response(StatusCode::CREATED, row);
        }

        let canonical = body["uuid"].as_str().unwrap();
        let public = Uuid::new_v5(&CHANNEL_TOPIC.parse().unwrap(), canonical.as_bytes());
        let poll = PublishedPoll::new(public, payload);
        let row = poll.for_reader(USER);
        assert!(self.confirmed.lock().unwrap().replace(poll).is_none());
        if let Some(delay) = delay {
            delay.await.expect("тест разрешает первый ответ");
            // Опрос уже сохранён, но клиент не получил квитанцию о создании.
            return json_response(StatusCode::BAD_GATEWAY, json!({"error": "upstream_error"}));
        }
        json_response(StatusCode::CREATED, row)
    }

    /// Обрабатывает отказ, потерянную квитанцию и идемпотентный повтор голоса.
    pub(super) async fn vote(
        &self,
        request: Request<Incoming>,
        user: &'static str,
    ) -> Response<Full<Bytes>> {
        let path = request.uri().path().to_owned();
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let attempt = {
            let mut attempts = self.vote_attempts.lock().unwrap();
            attempts.push((user, body.clone()));
            attempts
                .iter()
                .filter(|(reader, _)| *reader == user)
                .count()
        };
        let (row, revotable) = {
            let mut confirmed = self.confirmed.lock().unwrap();
            let poll = confirmed.as_mut().unwrap();
            let message = poll.author_row["uuid"].as_str().unwrap();
            let question = poll.author_row["payload"]["questions"][0]["uuid"].clone();
            assert_eq!(path, format!("{MESSAGES}{message}/actions/vote/invoke"));
            let revotable = poll.author_row["payload"]["allow_revote"] == true;
            if revotable {
                assert_eq!(user, PEER);
                assert_eq!(body["question_uuid"], question);
                assert!(
                    poll.author_row["payload"]["questions"][0]["options"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|option| option["uuid"] == body["option_uuid"])
                );
                poll.set_vote(
                    user,
                    &question,
                    &body["option_uuid"],
                    body["selected"].as_bool().unwrap(),
                );
            } else {
                let option_index = usize::from(user == PEER);
                let option =
                    poll.author_row["payload"]["questions"][0]["options"][option_index]["uuid"]
                        .clone();
                assert_eq!(
                    body,
                    json!({"question_uuid": question, "option_uuid": option, "selected": true})
                );
                match (user, attempt) {
                    (PEER, 1) => {
                        return json_response(
                            StatusCode::CONFLICT,
                            json!({"error": "vote_conflict"}),
                        );
                    }
                    (PEER, 2) => {
                        // Голос дошёл до сервера, но ответ потерялся.
                        poll.set_vote(user, &question, &option, true);
                        return json_response(
                            StatusCode::BAD_GATEWAY,
                            json!({"error": "upstream_error"}),
                        );
                    }
                    (PEER, 3) => {}
                    (USER, 1) => poll.set_vote(user, &question, &option, true),
                    _ => panic!("Лишняя попытка голосования {user}: {attempt}"),
                }
            }
            (poll.for_reader(user), revotable)
        };
        if revotable {
            let receipt = self.lost_revote_receipts.lock().unwrap().pop_front();
            if let Some(delay) = receipt {
                if let Some(delay) = delay {
                    delay.await.expect("тест разрешает потерю квитанции");
                }
                return json_response(StatusCode::BAD_GATEWAY, json!({"error": "upstream_error"}));
            }
        }
        if user == USER {
            let delay = self.respond_to_author_after.lock().unwrap().take();
            if let Some(delay) = delay {
                delay.await.expect("тест разрешает ответ о голосе автора");
            }
        }
        json_response(StatusCode::OK, row)
    }

    /// Проверяет владельца, публичный UUID и параметры запроса, затем отвечает как REST API.
    pub(super) async fn voters(
        &self,
        request: Request<Incoming>,
        user: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(user, USER);
        let row = self.for_reader(user).unwrap();
        let id = row["uuid"].as_str().unwrap();
        assert_eq!(request.uri().path(), format!("{MESSAGES}{id}/poll_voters/"));
        let query = request.uri().query().unwrap();
        let params: std::collections::BTreeMap<_, _> = query
            .split('&')
            .map(|pair| pair.split_once('=').unwrap())
            .collect();
        let cursor = params
            .get("page_marker")
            .map(|cursor| cursor.parse().unwrap());
        let option = params["option_uuid"].parse().unwrap();
        assert_eq!(
            params["question_uuid"],
            row["payload"]["questions"][0]["uuid"].as_str().unwrap()
        );
        assert_eq!(params.len(), 2 + usize::from(cursor.is_some()));
        self.voter_requests.lock().unwrap().push((option, cursor));
        let reply = self
            .voter_replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("сервер получил незапланированный запрос голосовавших");
        assert_eq!((option, cursor), (reply.option, reply.cursor));
        if let Some(release) = reply.release {
            release
                .await
                .expect("тест разрешает ответ со списком голосовавших");
        }
        let (voters, marker) = match reply.page {
            Ok(page) => page,
            Err(status) => return json_response(status, json!({"error": "voters_unavailable"})),
        };
        let mut response = json_response(
            StatusCode::OK,
            json!(
                voters
                    .iter()
                    .map(|voter| json!({"uuid": voter}))
                    .collect::<Vec<_>>()
            ),
        );
        if let Some(marker) = marker {
            response
                .headers_mut()
                .insert("X-Pagination-Marker", marker.to_string().parse().unwrap());
        }
        response
    }

    /// Возвращает принятую строку с выбором текущего аккаунта.
    pub(super) fn for_reader(&self, user: &str) -> Option<Value> {
        self.confirmed
            .lock()
            .unwrap()
            .as_ref()
            .map(|poll| poll.for_reader(user))
    }

    /// Возвращает события конкретного читателя, чтобы другой вход не получил его выбор.
    pub(super) fn poll_events(&self, user: &str) -> &broadcast::Sender<RecoverySignal> {
        if user == USER {
            &self.live
        } else {
            &self.peer_live
        }
    }

    /// Закрывает опрос после фиксации голоса автора, пока его HTTP-ответ задержан.
    fn close(&self) {
        let mut confirmed = self.confirmed.lock().unwrap();
        let row = &mut confirmed.as_mut().unwrap().author_row;
        row["poll_state"]["revision"] = json!(4);
        row["poll_state"]["is_closed"] = json!(true);
        row["payload"]["closed_at"] = json!("2026-11-17T10:02:00Z");
    }

    /// Передаёт то же сообщение по WSS после того, как UI уже принял квитанцию.
    fn publish_created(&self) {
        self.publish(USER, 2, "created", self.for_reader(USER).unwrap());
    }

    /// Отдаёт снимок отдельному читателю с заданным номером события.
    fn publish(&self, user: &str, version: u64, action: &str, mut row: Value) {
        row["kind"] = json!(format!("message.{action}"));
        let event = json!({
            "schema_version": 1, "uuid": Uuid::new_v4(),
            "epoch_generation": "local", "epoch_version": version,
            "project_id": PROJECT, "user_uuid": user,
            "object_type": "message", "action": action, "payload": row
        });
        assert!(
            self.poll_events(user)
                .send(RecoverySignal::Event(event))
                .is_ok()
        );
    }
}

/// Форма отправляет три строки в исходном порядке и повторяет тот же POST после потери квитанции.
#[gpui::test]
fn native_topic_poll_retries_the_same_request_and_renders_once(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release, respond_after) = oneshot::channel();
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        polls: Some(Fixture::new(Some(respond_after), None)),
        ..Received::default()
    });
    let fixture = server.state.polls.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let owner = account.context.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, mut ui) = poll_window(cx, &runtime, events);
    let ui = &mut ui;
    open_poll_topic(&client, ui);
    until(
        ui,
        "автор подключился к WSS и видит редактор",
        |ui| {
            server.state.ready.load(Ordering::SeqCst) != 0
                && ui.debug_bounds("composer-toolbar-toggle").is_some()
        },
    );
    assert!(ui.debug_bounds("composer-toolbar").is_none());
    assert!(ui.debug_bounds(ACTION).is_none());
    expand_poll_toolbar(ui);

    let toolbar = ui.debug_bounds("composer-toolbar").unwrap();
    let time = ui.debug_bounds("composer-insert-time").unwrap();
    let poll = ui.debug_bounds(ACTION).unwrap();
    let link = ui.debug_bounds("composer-format-link").unwrap();
    assert_eq!(poll.top(), toolbar.top());
    assert_eq!(poll.left() - time.right(), px(8.));
    assert_eq!(link.left() - poll.right(), px(17.));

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
    ui.simulate_input(" УТРОМ ");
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
    // После исправления ошибки меняется высота формы и положение кнопок.
    ui.update(|window, app| window.draw(app).clear());
    click(ui, ADD_OPTION);
    until(ui, "добавлена третья строка", |ui| {
        ui.debug_bounds(THIRD_OPTION).is_some()
    });
    ui.simulate_input("Удалённый вариант");
    click(ui, ADD_OPTION);
    until(
        ui,
        "добавлена четвёртая строка",
        |ui| ui.debug_bounds(FOURTH_OPTION).is_some(),
    );
    let fourth_top = ui
        .debug_bounds(FOURTH_OPTION)
        .expect("четвёртая строка видна перед удалением")
        .top();
    click(ui, REMOVE_THIRD);
    until(
        ui,
        "четвёртая строка поднялась после удаления третьей",
        // GPUI оставляет границы исчезнувшего элемента в debug_bounds.
        |ui| {
            ui.debug_bounds(FOURTH_OPTION)
                .is_some_and(|row| row.top() < fourth_top)
        },
    );
    // После удаления фокус переходит на сохранившуюся строку.
    ui.simulate_input(THIRD);
    ui.update(|window, app| window.draw(app).clear());
    click(ui, SUBMIT);
    until(
        ui,
        "локальный сервер удерживает ответ первого POST",
        |_| fixture.attempts.lock().unwrap().len() == 1,
    );
    click(ui, ADD_OPTION);
    click(ui, REMOVE_FOURTH);
    click(ui, SUBMIT);
    click(ui, CANCEL);
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
    assert!(ui.debug_bounds("poll-bubble").is_none());
    assert!(ui.debug_bounds(FOURTH_OPTION).is_some());
    assert!(ui.debug_bounds(FIFTH_OPTION).is_none());
    assert_eq!(fixture.attempts.lock().unwrap().len(), 1);

    release.send(()).unwrap();
    until(
        ui,
        "ошибка потери квитанции показана в открытой форме",
        |ui| {
            ui.debug_bounds(SEND_FAILED).is_some()
                && ui.read(|app| client.read(app).right_panel.read(app).has_modal())
        },
    );
    // Пустая строка не меняет вопрос и отправляемые варианты.
    click(ui, ADD_OPTION);
    until(
        ui,
        "добавлена пустая строка перед повтором",
        |ui| ui.debug_bounds(FIFTH_OPTION).is_some(),
    );
    click(ui, SUBMIT);
    until(
        ui,
        "сервер принял повторный POST",
        |_| fixture.attempts.lock().unwrap().len() == 2,
    );
    let confirmed = fixture.for_reader(USER).unwrap();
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

/// Подключает отдельное окно к событиям выбранного профиля.
fn poll_window(
    cx: &mut TestAppContext,
    runtime: &RuntimeClient,
    events: RuntimeEvents,
) -> (Entity<Client>, VisualTestContext) {
    let window = cx.add_window(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    let client = window.root(cx).unwrap();
    let mut ui = VisualTestContext::from_window(window.into(), cx);
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1150.), px(900.)));
    (client, ui)
}

/// Открывает нативную тему через каталог и возвращает адрес для чтения её кэша.
fn open_poll_topic(client: &Entity<Client>, ui: &mut VisualTestContext) -> ConversationAddress {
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
        "открылась выбранная нативная тема",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).address().route.scope.topic_id
                        == Some(CHANNEL_TOPIC.parse::<Uuid>().unwrap())
                })
            })
        },
    );
    ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .address()
            .clone()
    })
}

/// Раскрывает панель редактора темы и ждёт, когда станет доступна команда опроса.
fn expand_poll_toolbar(ui: &mut VisualTestContext) {
    if ui.debug_bounds("composer-toolbar").is_none() {
        until(
            ui,
            "доступна кнопка раскрытия редактора",
            |ui| ui.debug_bounds("composer-toolbar-toggle").is_some(),
        );
        click(ui, "composer-toolbar-toggle");
    }
    until(ui, "автор может создать опрос", |ui| {
        ui.debug_bounds(ACTION).is_some()
    });
}

/// Публикует один вопрос через штатную форму автора.
fn publish_from_composer(ui: &mut VisualTestContext) {
    expand_poll_toolbar(ui);
    click(ui, ACTION);
    until(
        ui,
        "открылась форма опроса автора",
        |ui| ui.debug_bounds(DIALOG).is_some(),
    );
    click(ui, "composer-poll-question");
    ui.simulate_input(QUESTION);
    click(ui, "composer-poll-option-one");
    ui.simulate_input(FIRST);
    click(ui, "composer-poll-option-two");
    ui.simulate_input(SECOND);
    click(ui, ADD_OPTION);
    until(
        ui,
        "появился третий вариант ответа",
        |ui| ui.debug_bounds(THIRD_OPTION).is_some(),
    );
    ui.simulate_input(THIRD);
    ui.update(|window, app| window.draw(app).clear());
    click(ui, SUBMIT);
}

/// Читает подтверждённый опрос в кэше, не запрашивая новую страницу у сервера.
fn cached_poll(runtime: &RuntimeClient, address: &ConversationAddress, id: Uuid) -> Option<Value> {
    let address = address.clone();
    futures::executor::block_on(runtime.request(move |services| async move {
        services
            .sync
            .history_windows(
                &address.route.owner,
                address.generation,
                address.route.scope,
            )
            .ok()?
            .into_iter()
            .flat_map(|window| window.messages)
            .find_map(|row| match row.body {
                MessageBody::Poll(payload) if row.id == id => Some(payload),
                _ => None,
            })
    }))
    .ok()
    .flatten()
}

/// Хранит динамический селектор на время теста по контракту GPUI debug_bounds.
fn selector(prefix: &str, suffix: &str) -> &'static str {
    Box::leak(format!("{prefix}-{suffix}").into_boxed_str())
}

/// Читает состояние фонового голосования в текущем разговоре.
fn vote_pending(client: &Entity<Client>, ui: &mut VisualTestContext, id: Uuid) -> bool {
    ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .tested_poll_vote_pending(id)
    })
}

/// Читает текущую ошибку голосования, поскольку GPUI хранит границы уже скрытых элементов.
fn vote_failed(client: &Entity<Client>, ui: &mut VisualTestContext, id: Uuid) -> bool {
    ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .tested_poll_vote_failed(id)
    })
}

/// Обновляет координаты варианта после перестройки карточки и нажимает его.
fn click_choice(ui: &mut VisualTestContext, choice: &'static str) {
    ui.update(|window, app| window.draw(app).clear());
    click(ui, choice);
}

/// Голос второго участника подтверждается по HTTPS и приходит автору по WSS без чужого выбора.
#[gpui::test]
fn native_topic_poll_vote_keeps_reader_state_across_retry_and_late_updates(
    cx: &mut TestAppContext,
) {
    cx.update(bind_keys);
    let (release_author, respond_to_author_after) = oneshot::channel();
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        polls: Some(Fixture::new(None, Some(respond_to_author_after))),
        ..Received::default()
    });
    let fixture = server.state.polls.as_ref().unwrap();
    let a_profile = tempfile::tempdir().unwrap();
    let b_profile = tempfile::tempdir().unwrap();
    let a_account = saved_account(&server, USER, Uuid::nil());
    let b_account = saved_account(&server, PEER, PEER.parse().unwrap());
    let a_storage = Storage::open(a_profile.path().join("messenger.sqlite3")).unwrap();
    let b_storage = Storage::open(b_profile.path().join("messenger.sqlite3")).unwrap();
    let (a_runtime, a_events) = start_runtime(a_profile.path(), a_account);
    let (b_runtime, b_events) = start_runtime(b_profile.path(), b_account);
    let (a_client, mut a_ui) = poll_window(cx, &a_runtime, a_events);
    let a_ui = &mut a_ui;
    let a_address = open_poll_topic(&a_client, a_ui);
    publish_from_composer(a_ui);
    until(
        a_ui,
        "квитанция создания показала опрос у автора",
        |ui| ui.debug_bounds("poll-bubble").is_some(),
    );
    let (b_client, mut b_ui) = poll_window(cx, &b_runtime, b_events);
    let b_ui = &mut b_ui;
    let b_address = open_poll_topic(&b_client, b_ui);

    let a_initial = fixture.for_reader(USER).unwrap();
    let b_initial = fixture.for_reader(PEER).unwrap();
    let id = a_initial["uuid"].as_str().unwrap().parse::<Uuid>().unwrap();
    let question = &a_initial["payload"]["questions"][0];
    let first = question["options"][0]["uuid"].as_str().unwrap();
    let second = question["options"][1]["uuid"].as_str().unwrap();
    let a_choice = selector("poll-choice", first);
    let b_choice = selector("poll-choice", second);
    let b_selected = selector("poll-selected", second);
    let result = selector("poll-answer-result", &format!("{second}-1"));
    let error = selector("poll-vote-error", &id.to_string());
    let b_cursor = || {
        b_storage
            .cursor(&b_address.route.owner, SOURCE_ID)
            .unwrap()
            .map(|cursor| cursor.epoch_version)
    };
    let a_cursor = || {
        a_storage
            .cursor(&a_address.route.owner, SOURCE_ID)
            .unwrap()
            .map(|cursor| cursor.epoch_version)
    };

    until(
        b_ui,
        "B видит варианты и оба клиента сохранили начальные позиции WSS",
        |ui| {
            ui.debug_bounds(b_choice).is_some()
                && server.state.ready.load(Ordering::SeqCst) >= 2
                && a_cursor() == Some(1)
                && b_cursor() == Some(1)
        },
    );
    let b_cursor_before_vote = b_cursor();
    click_choice(b_ui, b_choice);
    until(
        b_ui,
        "B видит отказ сервера после первого выбора",
        |ui| ui.debug_bounds(error).is_some(),
    );
    assert!(b_ui.debug_bounds(b_selected).is_none());
    assert_eq!(
        cached_poll(&b_runtime, &b_address, id).unwrap()["_poll_state"]["revision"],
        1
    );

    click_choice(b_ui, b_choice);
    until(
        b_ui,
        "сервер сохранил голос при потерянной квитанции",
        |_| fixture.for_reader(PEER).unwrap()["poll_state"]["revision"] == 2,
    );
    until(
        b_ui,
        "кнопка B доступна после потерянной квитанции",
        |ui| !vote_pending(&b_client, ui, id),
    );
    assert!(b_ui.debug_bounds(b_selected).is_none());
    click_choice(b_ui, b_choice);
    until(
        b_ui,
        "B видит личный выбор из HTTP без WSS",
        |ui| ui.debug_bounds(b_selected).is_some() && ui.debug_bounds(result).is_some(),
    );
    assert_eq!(b_cursor(), b_cursor_before_vote);
    let a_voted = fixture.for_reader(USER).unwrap();
    let b_voted = fixture.for_reader(PEER).unwrap();
    assert_eq!(
        cached_poll(&b_runtime, &b_address, id).unwrap()["_poll_state"],
        b_voted["poll_state"]
    );

    fixture.publish(USER, 2, "updated", a_voted.clone());
    until(
        a_ui,
        "A видит новый результат без перезагрузки темы",
        |ui| ui.debug_bounds(result).is_some() && a_cursor() == Some(2),
    );
    assert!(a_ui.debug_bounds(b_selected).is_none());
    assert_eq!(
        cached_poll(&a_runtime, &a_address, id).unwrap()["_poll_state"],
        a_voted["poll_state"]
    );

    // Повторная доставка и более старая ревизия имеют новые позиции журнала.
    fixture.publish(USER, 3, "updated", a_voted.clone());
    fixture.publish(USER, 4, "updated", a_initial);
    fixture.publish(PEER, 2, "updated", b_voted.clone());
    fixture.publish(PEER, 3, "updated", b_initial);
    until(
        a_ui,
        "A применил позиции повторного и старого событий",
        |_| a_cursor() == Some(4),
    );
    until(
        b_ui,
        "B применил позиции повторного и старого событий",
        |_| b_cursor() == Some(3),
    );
    assert_eq!(
        cached_poll(&a_runtime, &a_address, id).unwrap()["_poll_state"],
        a_voted["poll_state"]
    );
    assert_eq!(
        cached_poll(&b_runtime, &b_address, id).unwrap()["_poll_state"],
        b_voted["poll_state"]
    );
    click_choice(b_ui, b_choice);
    click_choice(b_ui, a_choice);

    click(b_ui, CHAT_ROW);
    until(b_ui, "B перешёл из темы в личку", |ui| {
        ui.read(|app| {
            b_client
                .read(app)
                .conversation
                .as_ref()
                .is_some_and(|view| {
                    view.read(app).address().route.scope.stream_id
                        == STREAM.parse::<Uuid>().unwrap()
                })
        })
    });
    click(b_ui, CHANNEL_TOPIC_ROW);
    until(
        b_ui,
        "B снова открыл тему с одной карточкой опроса",
        |ui| {
            ui.read(|app| {
                b_client
                    .read(app)
                    .conversation
                    .as_ref()
                    .is_some_and(|view| {
                        let view = view.read(app);
                        view.address() != &b_address && view.tested_history_row_count(id) == 1
                    })
            })
        },
    );
    assert_eq!(
        cached_poll(&b_runtime, &b_address, id).unwrap()["_poll_state"],
        b_voted["poll_state"]
    );

    click_choice(a_ui, a_choice);
    until(
        a_ui,
        "HTTP-ответ автора удержан после фиксации голоса",
        |_| fixture.for_reader(USER).unwrap()["poll_state"]["revision"] == 3,
    );
    assert!(vote_pending(&a_client, a_ui, id));
    fixture.close();
    let closed = fixture.for_reader(USER).unwrap();
    fixture.publish(USER, 5, "updated", closed.clone());
    until(
        a_ui,
        "автор получил закрытие по WSS раньше HTTP",
        |_| {
            cached_poll(&a_runtime, &a_address, id).is_some_and(|poll| {
                poll["_poll_state"] == closed["poll_state"] && a_cursor() == Some(5)
            })
        },
    );
    release_author.send(()).unwrap();
    until(
        a_ui,
        "завершился POST с устаревшей ревизией",
        |ui| !vote_pending(&a_client, ui, id),
    );
    a_ui.update(|window, app| window.draw(app).clear());
    assert!(a_ui.debug_bounds(error).is_none());
    let poll = cached_poll(&a_runtime, &a_address, id).unwrap();
    assert_eq!(poll["_poll_state"], closed["poll_state"]);
    assert_eq!(poll["closed_at"], closed["payload"]["closed_at"]);
    assert_eq!(a_cursor(), Some(5));
    {
        let attempts = fixture.vote_attempts.lock().unwrap();
        assert_eq!(attempts.len(), 4);
        assert_eq!(attempts[0], attempts[1]);
        assert_eq!(attempts[1], attempts[2]);
    }
    for runtime in [a_runtime, b_runtime] {
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }
}

/// В завершённой теме WSS подтверждает выбор и замену при обоих порядках доставки сбоя HTTP.
#[gpui::test]
fn native_topic_poll_revote_keeps_after_vote_results_private(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let [id, question, first, second] = [601, 602, 603, 604].map(Uuid::from_u128);
    let mut poll = PublishedPoll::new(
        id,
        &json!({
            "kind": "poll", "multiple_answers": false, "is_anonymous": true,
            "allow_revote": true, "results_visibility": "after_vote",
            "allow_adding_options": false, "closes_at": null,
            "questions": [{"uuid": question, "text": QUESTION, "options": [
                {"uuid": first, "text": FIRST}, {"uuid": second, "text": SECOND}
            ]}]
        }),
    );
    poll.set_vote(USER, &json!(question), &json!(first), true);
    let (release_receipt, receive_release) = oneshot::channel();
    let fixture = Fixture {
        confirmed: Mutex::new(Some(poll)),
        lost_revote_receipts: Mutex::new(VecDeque::from([Some(receive_release), None])),
        ..Fixture::new(None, None)
    };
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance {
            gate: Mutex::new(TopicGate::Closed),
            ..Default::default()
        }),
        polls: Some(fixture),
        ..Default::default()
    });
    let fixture = server.state.polls.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, PEER, PEER.parse().unwrap());
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, mut ui) = poll_window(cx, &runtime, events);
    let address = open_poll_topic(&client, &mut ui);

    let first_choice = selector("poll-choice", &first.to_string());
    let second_choice = selector("poll-choice", &second.to_string());
    let first_selected = selector("poll-selected", &first.to_string());
    let second_selected = selector("poll-selected", &second.to_string());
    let hidden_result = selector("poll-answer-result-hidden", &first.to_string());
    let result = selector("poll-answer-result", &format!("{first}-1"));
    let replaced_result = selector("poll-answer-result", &format!("{first}-2"));
    let error = selector("poll-vote-error", &id.to_string());
    until(
        &mut ui,
        "в завершённой теме видны ответы опроса и B подключён к WSS",
        |ui| {
            ui.debug_bounds(second_choice).is_some()
                && ui.debug_bounds(hidden_result).is_some()
                && server.state.ready.load(Ordering::SeqCst) != 0
        },
    );
    assert!(ui.debug_bounds(result).is_none());

    click_choice(&mut ui, second_choice);
    until(
        &mut ui,
        "первый выбор записан, ответ HTTP ещё удержан",
        |_| fixture.for_reader(PEER).unwrap()["poll_state"]["revision"] == 3,
    );
    fixture.publish(PEER, 2, "updated", fixture.for_reader(PEER).unwrap());
    until(
        &mut ui,
        "B видит свой выбор из WSS до ответа HTTP",
        |ui| ui.debug_bounds(second_selected).is_some() && ui.debug_bounds(result).is_some(),
    );
    assert!(vote_pending(&client, &mut ui, id));
    click_choice(&mut ui, second_choice);
    ui.run_until_parked();
    assert_eq!(fixture.vote_attempts.lock().unwrap().len(), 1);
    release_receipt.send(()).unwrap();
    until(
        &mut ui,
        "удержанный POST завершился без ошибки B",
        |ui| !vote_pending(&client, ui, id),
    );
    assert!(!vote_failed(&client, &mut ui, id));
    assert!(ui.debug_bounds(error).is_none());
    assert_eq!(
        cached_poll(&runtime, &address, id).unwrap()["_poll_state"]["my_votes"],
        json!([{"question_uuid": question, "option_uuids": [second]}])
    );

    click_choice(&mut ui, first_choice);
    until(
        &mut ui,
        "сбой POST замены показан до события WSS",
        |ui| vote_failed(&client, ui, id) && ui.debug_bounds(error).is_some(),
    );
    assert_eq!(fixture.vote_attempts.lock().unwrap().len(), 2);
    assert_eq!(
        cached_poll(&runtime, &address, id).unwrap()["_poll_state"]["my_votes"],
        json!([{"question_uuid": question, "option_uuids": [second]}])
    );
    fixture.publish(PEER, 3, "updated", fixture.for_reader(PEER).unwrap());
    until(
        &mut ui,
        "WSS подтверждает замену и убирает показанную ошибку",
        |ui| {
            !vote_failed(&client, ui, id)
                && ui.debug_bounds(first_selected).is_some()
                && ui.debug_bounds(replaced_result).is_some()
        },
    );
    assert_eq!(fixture.vote_attempts.lock().unwrap().len(), 2);
    let replaced = cached_poll(&runtime, &address, id).unwrap();
    assert_eq!(
        replaced["_poll_state"]["my_votes"],
        json!([{"question_uuid": question, "option_uuids": [first]}])
    );

    click_choice(&mut ui, first_choice);
    until(
        &mut ui,
        "отзыв подтверждён без изменения голоса автора",
        |ui| {
            !vote_pending(&client, ui, id)
                && cached_poll(&runtime, &address, id).is_some_and(|poll| {
                    poll["_poll_state"]["my_votes"] == json!([])
                        && poll["_poll_state"]["voter_count"] == 1
                })
        },
    );
    let attempts = server
        .state
        .polls
        .as_ref()
        .unwrap()
        .vote_attempts
        .lock()
        .unwrap();
    assert_eq!(
        attempts.as_slice(),
        [
            (
                PEER,
                json!({"question_uuid": question, "option_uuid": second, "selected": true})
            ),
            (
                PEER,
                json!({"question_uuid": question, "option_uuid": first, "selected": true})
            ),
            (
                PEER,
                json!({"question_uuid": question, "option_uuid": first, "selected": false})
            ),
        ]
    );
    drop(attempts);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

const VOTERS_MORE: &str = "poll-voters-more";
const VOTERS_RETRY: &str = "poll-voters-retry";

/// Готовит опрос с полным, частичным и отсутствующим превью голосовавших.
fn poll_with_voter_previews() -> (PublishedPoll, [Uuid; 3]) {
    let [id, question, complete, partial, missing] = [701, 702, 703, 704, 705].map(Uuid::from_u128);
    let mut poll = PublishedPoll::new(
        id,
        &json!({
            "kind": "poll", "multiple_answers": false, "is_anonymous": false,
            "allow_revote": true, "results_visibility": "always",
            "allow_adding_options": false, "closes_at": null,
            "questions": [{"uuid": question, "text": QUESTION, "options": [
                {"uuid": complete, "text": FIRST}, {"uuid": partial, "text": SECOND},
                {"uuid": missing, "text": THIRD}
            ]}]
        }),
    );
    poll.author_row["poll_state"]["voter_count"] = json!(5);
    let question = &mut poll.author_row["poll_state"]["questions"][0];
    question["voter_count"] = json!(5);
    question["option_counts"] =
        json!({complete.to_string(): 1, partial.to_string(): 3, missing.to_string(): 1});
    question["option_voter_previews"] = json!({
        complete.to_string(): [USER], partial.to_string(): [PEER],
    });
    (poll, [complete, partial, missing])
}

/// Поднимает готовый опрос в нативной теме и выдаёт окно обычного клиента.
fn voter_window(
    cx: &mut TestAppContext,
    poll: PublishedPoll,
    replies: Vec<VotersReply>,
) -> (
    Server,
    tempfile::TempDir,
    RuntimeClient,
    Entity<Client>,
    VisualTestContext,
) {
    cx.update(bind_keys);
    let server = voter_server(poll, replies);
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, mut ui) = poll_window(cx, &runtime, events);
    open_poll_topic(&client, &mut ui);
    (server, profile, runtime, client, ui)
}

/// Готовит сервер с заданным опросом и страницами голосовавших.
fn voter_server(poll: PublishedPoll, replies: Vec<VotersReply>) -> Server {
    Server::serve(Received {
        topic: Some(TopicAcceptance {
            gate: Mutex::new(TopicGate::Closed),
            ..Default::default()
        }),
        polls: Some(Fixture {
            confirmed: Mutex::new(Some(poll)),
            voter_replies: Mutex::new(replies.into()),
            ..Fixture::new(None, None)
        }),
        ..Default::default()
    })
}

/// Ждёт координат элемента, обновляет их и нажимает штатную кнопку.
fn click_voters_control(ui: &mut VisualTestContext, control: &'static str) {
    until(ui, control, |ui| ui.debug_bounds(control).is_some());
    click_choice(ui, control);
}

/// Ждёт отрисовки строки конкретного голосовавшего в модальном списке.
fn wait_voter(ui: &mut VisualTestContext, voter: Uuid) {
    let row = selector("poll-voter", &voter.to_string());
    until(
        ui,
        "список показывает полученного участника",
        |ui| ui.debug_bounds(row).is_some(),
    );
}

/// Проверяет, осталась ли модальная панель в дереве после закрытия.
fn voters_modal(client: &Entity<Client>, ui: &mut VisualTestContext) -> bool {
    ui.read(|app| client.read(app).right_panel.read(app).has_modal())
}

/// Закрытый публичный опрос показывает превью и продолжает список от последнего UUID.
#[gpui::test]
fn native_topic_poll_voters_open_previews_and_retry_exclusive_pages(cx: &mut TestAppContext) {
    let (mut poll, [complete, partial, missing]) = poll_with_voter_previews();
    poll.author_row["poll_state"]["is_closed"] = json!(true);
    poll.author_row["payload"]["closed_at"] = json!("2026-11-17T10:02:00Z");
    let preview = PEER.parse().unwrap();
    let [next, last, initial] =
        [801, 802, 803].map(|suffix| Uuid::from_u128(u128::MAX - 1000 + suffix));
    let replies = vec![
        VotersReply {
            option: partial,
            cursor: Some(preview),
            page: Err(StatusCode::BAD_GATEWAY),
            release: None,
        },
        VotersReply {
            option: partial,
            cursor: Some(preview),
            page: Ok((vec![next], Some(next))),
            release: None,
        },
        VotersReply {
            option: partial,
            cursor: Some(next),
            page: Ok((vec![last], None)),
            release: None,
        },
        VotersReply {
            option: missing,
            cursor: None,
            page: Ok((vec![initial], None)),
            release: None,
        },
    ];
    let (server, _profile, _runtime, client, mut ui) = voter_window(cx, poll, replies);
    let fixture = server.state.polls.as_ref().unwrap();
    click_voters_control(
        &mut ui,
        selector("poll-option-voters", &complete.to_string()),
    );
    wait_voter(&mut ui, USER.parse().unwrap());
    assert!(fixture.voter_requests.lock().unwrap().is_empty());
    assert!(ui.debug_bounds(VOTERS_MORE).is_none());
    ui.simulate_keystrokes("escape");
    until(&mut ui, "Escape закрыл список", |ui| {
        !voters_modal(&client, ui)
    });

    click_voters_control(
        &mut ui,
        selector("poll-option-voters", &partial.to_string()),
    );
    wait_voter(&mut ui, preview);
    click_voters_control(&mut ui, VOTERS_MORE);
    click_voters_control(&mut ui, VOTERS_RETRY);
    wait_voter(&mut ui, next);
    click_voters_control(&mut ui, VOTERS_MORE);
    wait_voter(&mut ui, last);
    ui.simulate_keystrokes("escape");
    until(
        &mut ui,
        "список закрыт перед выбором варианта без превью",
        |ui| !voters_modal(&client, ui),
    );

    click_voters_control(
        &mut ui,
        selector("poll-option-voters", &missing.to_string()),
    );
    wait_voter(&mut ui, initial);
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [
            (partial, Some(preview)),
            (partial, Some(preview)),
            (partial, Some(next)),
            (missing, None),
        ]
    );
}

/// Отзыв голоса в режиме after_vote скрывает список и отбрасывает запоздалый результат.
#[gpui::test]
fn native_topic_poll_voters_drop_inflight_page_when_access_changes(cx: &mut TestAppContext) {
    let (mut poll, [complete, partial, _]) = poll_with_voter_previews();
    poll.author_row["payload"]["results_visibility"] = json!("after_vote");
    let question = poll.author_row["payload"]["questions"][0]["uuid"].clone();
    poll.author_row["poll_state"]["my_votes"] =
        json!([{"question_uuid": question, "option_uuids": [complete]}]);
    let preview = PEER.parse().unwrap();
    let late = Uuid::from_u128(u128::MAX);
    let (release, response_waits) = oneshot::channel();
    let (server, _profile, _runtime, client, mut ui) = voter_window(
        cx,
        poll,
        vec![VotersReply {
            option: partial,
            cursor: Some(preview),
            page: Ok((vec![late], None)),
            release: Some(response_waits),
        }],
    );
    let fixture = server.state.polls.as_ref().unwrap();
    click_voters_control(
        &mut ui,
        selector("poll-option-voters", &partial.to_string()),
    );
    wait_voter(&mut ui, preview);
    click_voters_control(&mut ui, VOTERS_MORE);
    until(
        &mut ui,
        "сервер удерживает страницу",
        |_| {
            fixture.voter_requests.lock().unwrap().len() == 1
                && server.state.ready.load(Ordering::SeqCst) != 0
        },
    );

    let mut hidden = fixture.for_reader(USER).unwrap();
    hidden["poll_state"]["my_votes"] = json!([]);
    hidden["poll_state"]["revision"] = json!(2);
    // Намеренно оставляем заполненное превью в снимке без права просмотра.
    fixture.publish(USER, 2, "updated", hidden);
    until(
        &mut ui,
        "потеря доступа очистила список",
        |ui| !voters_modal(&client, ui) || ui.debug_bounds("poll-voters-unavailable").is_some(),
    );

    let _ = release.send(());
    let hidden_result = selector("poll-answer-result-hidden", &complete.to_string());
    until(
        &mut ui,
        "приватный результат дошёл до карточки",
        |ui| ui.debug_bounds(hidden_result).is_some(),
    );
    ui.run_until_parked();
    assert!(
        ui.debug_bounds(selector("poll-voter", &late.to_string()))
            .is_none()
    );
    if voters_modal(&client, &mut ui) {
        ui.simulate_keystrokes("escape");
        until(
            &mut ui,
            "приватный список закрыт",
            |ui| !voters_modal(&client, ui),
        );
    }
    let old_entry = selector("poll-option-voters", &partial.to_string());
    // GPUI помнит старые координаты. Клик по прежнему месту проверяет отсутствие активного входа.
    click_choice(&mut ui, old_entry);
    ui.run_until_parked();
    assert!(!voters_modal(&client, &mut ui));
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [(partial, Some(preview))]
    );
}

/// При смене варианта и вопроса запоздавшие страницы не добавляются к новому списку.
#[gpui::test]
fn native_topic_poll_voters_switch_option_and_question_while_page_is_inflight(
    cx: &mut TestAppContext,
) {
    let (mut poll, [_, partial, missing]) = poll_with_voter_previews();
    let [
        question,
        cross_option,
        cross_voter,
        late_option,
        late_question,
    ] = [811, 812, 813, 814, 815].map(Uuid::from_u128);
    poll.author_row["payload"]["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "uuid": question, "text": "Где созвонимся?",
            "options": [
                {"uuid": cross_option, "text": "В чате"},
                {"uuid": Uuid::from_u128(816), "text": "В приложении"}
            ]
        }));
    poll.author_row["poll_state"]["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "question_uuid": question,
            "voter_count": 1,
            "option_counts": {cross_option.to_string(): 1},
            "option_voter_previews": {cross_option.to_string(): [cross_voter]}
        }));
    let (release_option, delayed_option) = delayed_voter_reply(missing, late_option);
    let (release_question, delayed_question) = delayed_voter_reply(missing, late_question);
    let (server, _profile, _runtime, client, mut ui) =
        voter_window(cx, poll, vec![delayed_option, delayed_question]);
    let fixture = server.state.polls.as_ref().unwrap();
    click_voters_control(&mut ui, "poll-overview");

    let missing_tab = selector("poll-voters-option", &missing.to_string());
    click_voters_control(&mut ui, missing_tab);
    wait_voter_requests(&mut ui, fixture, 1);
    click_voters_control(
        &mut ui,
        selector("poll-voters-option", &partial.to_string()),
    );
    wait_voter(&mut ui, PEER.parse().unwrap());
    let _ = release_option.send(());

    click_voters_control(&mut ui, missing_tab);
    wait_voter_requests(&mut ui, fixture, 2);
    click_voters_control(
        &mut ui,
        selector("poll-voters-option", &cross_option.to_string()),
    );
    wait_voter(&mut ui, cross_voter);
    let _ = release_question.send(());

    ui.run_until_parked();
    assert!(voters_modal(&client, &mut ui));
    for stale in [late_option, late_question] {
        assert!(
            ui.debug_bounds(selector("poll-voter", &stale.to_string()))
                .is_none()
        );
    }
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [(missing, None); 2]
    );
}

/// В анонимном опросе доступны числа, а имена и вход в список скрыты.
#[gpui::test]
fn native_topic_poll_voters_hide_anonymous_previews(cx: &mut TestAppContext) {
    let (mut poll, [complete, partial, missing]) = poll_with_voter_previews();
    poll.author_row["payload"]["is_anonymous"] = json!(true);
    let (server, _profile, _runtime, client, mut ui) = voter_window(cx, poll, vec![]);
    let result = selector("poll-answer-result", &format!("{complete}-1"));
    until(
        &mut ui,
        "карточка анонимного опроса показывает число голосов",
        |ui| ui.debug_bounds(result).is_some(),
    );
    for option in [complete, partial, missing] {
        assert!(
            ui.debug_bounds(selector("poll-option-voters", &option.to_string()))
                .is_none()
        );
    }
    assert!(ui.debug_bounds("poll-overview").is_none());
    assert!(!voters_modal(&client, &mut ui));
    assert!(
        server
            .state
            .polls
            .as_ref()
            .unwrap()
            .voter_requests
            .lock()
            .unwrap()
            .is_empty()
    );
}

/// Отказ по одному вопросу скрывает его варианты и сохраняет доступ к другому вопросу.
#[gpui::test]
fn native_topic_poll_voters_scope_after_vote_denial_to_one_question(cx: &mut TestAppContext) {
    let (mut poll, [complete, partial, _]) = poll_with_voter_previews();
    let [second_question, second_option, second_alternative] = [821, 822, 823].map(Uuid::from_u128);
    poll.author_row["payload"]["results_visibility"] = json!("after_vote");
    let first_question = poll.author_row["payload"]["questions"][0]["uuid"].clone();
    poll.author_row["payload"]["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "uuid": second_question, "text": "Где созвонимся?",
            "options": [
                {"uuid": second_option, "text": "В чате"},
                {"uuid": second_alternative, "text": "В приложении"}
            ]
        }));
    poll.author_row["poll_state"]["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "question_uuid": second_question,
            "voter_count": 1,
            "option_counts": {second_option.to_string(): 1, second_alternative.to_string(): 0},
            "option_voter_previews": {second_option.to_string(): [USER]}
        }));
    poll.author_row["poll_state"]["my_votes"] = json!([
        {"question_uuid": first_question, "option_uuids": [complete]},
        {"question_uuid": second_question, "option_uuids": [second_option]}
    ]);
    let preview = PEER.parse().unwrap();
    let (server, _profile, _runtime, client, mut ui) = voter_window(
        cx,
        poll,
        vec![VotersReply {
            option: partial,
            cursor: Some(preview),
            page: Err(StatusCode::FORBIDDEN),
            release: None,
        }],
    );
    let entry = selector("poll-option-voters", &partial.to_string());
    let other_first_entry = selector("poll-option-voters", &complete.to_string());
    click_voters_control(&mut ui, entry);
    wait_voter(&mut ui, preview);
    click_voters_control(&mut ui, VOTERS_MORE);
    until(
        &mut ui,
        "отказ сервера показан вместо списка",
        |ui| ui.debug_bounds("poll-voters-unavailable").is_some(),
    );
    assert!(ui.debug_bounds(VOTERS_RETRY).is_none());
    ui.simulate_keystrokes("escape");
    until(
        &mut ui,
        "состояние недоступности закрыто",
        |ui| !voters_modal(&client, ui),
    );
    // Старые координаты остаются в GPUI и позволяют проверить исчезновение кнопок.
    for stale_entry in [entry, other_first_entry] {
        click_choice(&mut ui, stale_entry);
        ui.run_until_parked();
        assert!(!voters_modal(&client, &mut ui));
    }
    click_voters_control(
        &mut ui,
        selector("poll-option-voters", &second_option.to_string()),
    );
    wait_voter(&mut ui, USER.parse().unwrap());
    assert!(voters_modal(&client, &mut ui));
    let fixture = server.state.polls.as_ref().unwrap();
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [(partial, Some(preview))]
    );
}

/// Локальный срок не раскрывает превью до подтверждения сервера, а отказ допускает повтор.
#[gpui::test]
fn native_topic_poll_voters_retry_deadline_before_server_closes_poll(cx: &mut TestAppContext) {
    let (mut poll, [_, partial, _]) = poll_with_voter_previews();
    poll.author_row["payload"]["results_visibility"] = json!("after_vote");
    poll.author_row["payload"]["closes_at"] = json!("2026-11-17T10:02:00Z");
    let stale = PEER.parse::<Uuid>().unwrap();
    let fresh = Uuid::from_u128(824);
    let (server, _profile, _runtime, client, mut ui) = voter_window(
        cx,
        poll,
        vec![
            VotersReply {
                option: partial,
                cursor: None,
                page: Err(StatusCode::FORBIDDEN),
                release: None,
            },
            VotersReply {
                option: partial,
                cursor: None,
                page: Ok((vec![fresh], None)),
                release: None,
            },
        ],
    );
    let entry = selector("poll-option-voters", &partial.to_string());
    click_voters_control(&mut ui, entry);
    until(
        &mut ui,
        "сервер ещё не открыл результат, диалог предлагает повтор",
        |ui| ui.debug_bounds(VOTERS_RETRY).is_some(),
    );
    let stale_row = selector("poll-voter", &stale.to_string());
    assert!(ui.debug_bounds(stale_row).is_none());
    click_voters_control(&mut ui, VOTERS_RETRY);
    wait_voter(&mut ui, fresh);
    assert!(voters_modal(&client, &mut ui));
    assert!(ui.debug_bounds(stale_row).is_none());
    let fixture = server.state.polls.as_ref().unwrap();
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [(partial, None); 2]
    );
}

/// Задерживает ответ для исходной темы или аккаунта до смены адреса в клиенте.
fn delayed_voter_reply(option: Uuid, voter: Uuid) -> (oneshot::Sender<()>, VotersReply) {
    let (release, response_waits) = oneshot::channel();
    (
        release,
        VotersReply {
            option,
            cursor: None,
            page: Ok((vec![voter], None)),
            release: Some(response_waits),
        },
    )
}

/// Ждёт запросов у сервера, пока клиент остаётся в модальном списке.
fn wait_voter_requests(ui: &mut VisualTestContext, fixture: &Fixture, count: usize) {
    until(
        ui,
        "сервер удерживает очередную страницу голосовавших",
        |_| fixture.voter_requests.lock().unwrap().len() == count,
    );
}

/// Смена темы и аккаунта через обычную маршрутизацию клиента закрывает список и отменяет запрос.
#[gpui::test]
fn native_topic_poll_voters_drop_inflight_pages_on_route_and_account_change(
    cx: &mut TestAppContext,
) {
    cx.update(bind_keys);
    let (poll, [_, _, missing]) = poll_with_voter_previews();
    let [old_topic, old_account, fresh] = [904, 905, 906].map(Uuid::from_u128);
    let (release_topic, delayed_topic) = delayed_voter_reply(missing, old_topic);
    let (release_account, delayed_account) = delayed_voter_reply(missing, old_account);
    let server = voter_server(
        poll,
        vec![
            delayed_topic,
            delayed_account,
            VotersReply {
                option: missing,
                cursor: None,
                page: Ok((vec![fresh], None)),
                release: None,
            },
        ],
    );
    let fixture = server.state.polls.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let author = saved_account(&server, USER, Uuid::nil());
    let other = saved_account(&server, PEER, PEER.parse().unwrap());
    let author_id = author.context.account_id.clone();
    let other_id = other.context.account_id.clone();
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&other)
        .unwrap();
    let (runtime, events) = start_runtime(profile.path(), author);
    let (client, mut ui) = poll_window(cx, &runtime, events);
    until(
        &mut ui,
        "оба аккаунта готовы к навигации",
        |ui| {
            server.state.ready.load(Ordering::SeqCst) >= 2
                && ui.debug_bounds(CHAT_ROW).is_some()
                && ui.read(|app| client.read(app).shell.accounts().len() == 2)
        },
    );
    click_account(&client, &mut ui, &author_id);
    click_voters_control(&mut ui, CHAT_ROW);
    until(&mut ui, "выбрана другая тема", |ui| {
        ui.read(|app| {
            client.read(app).conversation.as_ref().is_some_and(|view| {
                view.read(app).address().route.scope.stream_id == STREAM.parse::<Uuid>().unwrap()
            })
        })
    });
    let other_topic = ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .address()
            .clone()
    });

    let original = open_poll_topic(&client, &mut ui);
    let entry = selector("poll-option-voters", &missing.to_string());
    click_voters_control(&mut ui, entry);
    wait_voter_requests(&mut ui, fixture, 1);
    // Общий оверлей перехватывает мышь, поэтому отправляем обычное действие каталога.
    ui.update(|_, app| {
        client.update(app, |view, cx| {
            view.handle_action(
                ShellAction::Sidebar(SidebarAction::OpenChat {
                    route: other_topic.route,
                    generation: other_topic.generation,
                }),
                cx,
            );
        })
    });
    until(
        &mut ui,
        "другая тема закрыла список",
        |ui| {
            !voters_modal(&client, ui)
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        view.read(app).address().route.scope.stream_id
                            == STREAM.parse::<Uuid>().unwrap()
                    })
                })
        },
    );
    let _ = release_topic.send(());

    click_voters_control(&mut ui, CHANNEL_TOPIC_ROW);
    until(
        &mut ui,
        "вернулась исходная тема",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).address().route == original.route
                        && view
                            .read(app)
                            .tested_history_row_count(Uuid::from_u128(701))
                            == 1
                })
            })
        },
    );
    click_voters_control(&mut ui, entry);
    wait_voter_requests(&mut ui, fixture, 2);
    let other_session = ui.read(|app| {
        client
            .read(app)
            .shell
            .accounts()
            .iter()
            .find(|row| row.session.owner.account_id == other_id)
            .unwrap()
            .session
            .clone()
    });
    ui.update(|_, app| {
        client.update(app, |view, cx| {
            view.handle_action(ShellAction::SelectAccount(other_session), cx);
        })
    });
    until(
        &mut ui,
        "смена аккаунта закрыла список",
        |ui| {
            !voters_modal(&client, ui)
                && ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .selected()
                        .is_some_and(|session| session.owner.account_id == other_id)
                })
        },
    );
    let _ = release_account.send(());

    click_account(&client, &mut ui, &author_id);
    let route = original.route.clone();
    ui.update(|_, app| {
        client.update(app, |view, cx| {
            view.handle_action(
                ShellAction::Sidebar(SidebarAction::OpenChat {
                    route,
                    generation: original.generation,
                }),
                cx,
            );
        })
    });
    until(
        &mut ui,
        "исходный аккаунт снова видит опрос",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).address().route == original.route
                        && view
                            .read(app)
                            .tested_history_row_count(Uuid::from_u128(701))
                            == 1
                })
            })
        },
    );
    click_voters_control(&mut ui, entry);
    wait_voter(&mut ui, fresh);
    for stale in [old_topic, old_account] {
        assert!(
            ui.debug_bounds(selector("poll-voter", &stale.to_string()))
                .is_none()
        );
    }
    assert_eq!(
        *fixture.voter_requests.lock().unwrap(),
        [(missing, None); 3]
    );
}
