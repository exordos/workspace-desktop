//! Проверяет группировку, переход и отзыв системных баннеров через рабочую подписку GPUI.

use super::super::notification_groups::NotificationCommand;
use super::*;

const FIRST: Uuid = Uuid::from_u128(901);
const SECOND: Uuid = Uuid::from_u128(902);
const ANOTHER_TOPIC: Uuid = Uuid::from_u128(903);
const ANOTHER_OWNER: Uuid = Uuid::from_u128(904);
const AFTER_READ_HINT: Uuid = Uuid::from_u128(905);

/// Держит отдельный поток событий и отдельные флаги чтения каждого входа.
pub(super) struct Fixture {
    a: broadcast::Sender<RecoverySignal>, // События A в том же канале.
    b: broadcast::Sender<RecoverySignal>, // События B в двух темах.
    fail_next_exact: AtomicBool,          // Первый ответ сверки временно недоступен.
    exact_queries: AtomicUsize,           // Сверки точных UUID через REST после события темы.
    rows: Mutex<Vec<Value>>,              // Последние подтверждённые сервером строки для REST.
}

impl Fixture {
    /// Создаёт пустой канал и две независимые подписки.
    fn new() -> Self {
        Self {
            a: broadcast::channel(16).0,
            b: broadcast::channel(16).0,
            fail_next_exact: AtomicBool::new(false),
            exact_queries: AtomicUsize::new(0),
            rows: Mutex::default(),
        }
    }

    /// Подаёт события только сокету получателя.
    pub(super) fn events(&self, user: &str) -> &broadcast::Sender<RecoverySignal> {
        if user == USER { &self.a } else { &self.b }
    }

    /// Записывает сообщение и передаёт событие создания сокету получателя.
    fn publish(&self, user: &str, topic: &str, id: Uuid, version: u64) {
        let author = if user == USER { PEER } else { USER };
        let mut row = topic_message(
            user,
            author,
            id,
            &format!("2026-11-17T10:00:00.{:06}Z", id.as_u128()),
            "Сообщение для проверки баннеров",
        );
        row["topic_uuid"] = json!(topic);
        row["source_name"] = json!("native");
        row["read"] = json!(false);
        row["is_own"] = json!(false);
        {
            let mut rows = self.rows.lock().unwrap();
            if !rows.iter().any(|row| row["uuid"] == json!(id)) {
                rows.push(row.clone());
            }
        }
        row["kind"] = json!("message.created");
        self.event(user, "message", "created", version, row);
    }

    /// Обновляет точный флаг REST без нового события журнала.
    fn project_read(&self, id: Uuid) {
        let mut rows = self.rows.lock().unwrap();
        let stored = rows
            .iter_mut()
            .find(|row| row["uuid"] == json!(id))
            .unwrap();
        stored["read"] = json!(true);
    }

    /// Отмечает UUID и публикует точный флаг.
    fn mark_read(&self, id: Uuid, version: u64) {
        self.project_read(id);
        self.event(
            PEER,
            "message",
            "read",
            version,
            json!({
                "kind": "messages.read", "message_uuids": [id],
                "project_id": PROJECT, "user_uuid": PEER,
                "stream_uuid": CHANNEL, "topic_uuid": CHANNEL_TOPIC,
            }),
        );
    }

    /// Публикует нулевой счётчик темы отдельно от точных флагов REST.
    fn publish_topic_read(&self, user: &str, id: &str, version: u64) {
        let mut topic = channel_topic(user, TopicGate::Open);
        topic["uuid"] = json!(id);
        topic["kind"] = json!("topic.read");
        topic["unread_count"] = json!(0);
        self.event(user, "topic", "read", version, topic);
    }

    /// Отправляет тот же формат журнала, который клиент получает от серверного сокета.
    fn event(&self, user: &str, object_type: &str, action: &str, version: u64, payload: Value) {
        self.events(user)
            .send(RecoverySignal::Event(json!({
                "schema_version": 1, "uuid": Uuid::new_v4(),
                "epoch_generation": "local", "epoch_version": version,
                "project_id": PROJECT, "user_uuid": user,
                "object_type": object_type, "action": action, "payload": payload,
            })))
            .ok()
            .expect("Рабочий WebSocket уже подписан");
    }

    /// Возвращает исходный канал, его темы и точные страницы истории получателя.
    pub(super) fn response(
        &self,
        request: &Request<Incoming>,
        user: &str,
    ) -> Option<Response<Full<Bytes>>> {
        if request.method() != Method::GET {
            return None;
        }
        let path = request.uri().path();
        let topic = |id| {
            let mut topic = channel_topic(user, TopicGate::Open);
            topic["uuid"] = json!(id);
            topic["is_default"] = json!(id == CHANNEL_DEFAULT);
            topic
        };
        let channel = || {
            let mut channel = topic_channel(user, false);
            channel["source_name"] = json!("native");
            channel
        };
        let body = if path == STREAMS {
            json!([channel()])
        } else if path == format!("{STREAMS}{CHANNEL}") {
            channel()
        } else if path == TOPICS {
            json!([topic(CHANNEL_TOPIC), topic(CHANNEL_DEFAULT)])
        } else if [CHANNEL_TOPIC, CHANNEL_DEFAULT]
            .iter()
            .any(|id| path == format!("{TOPICS}{id}"))
        {
            topic(path.strip_prefix(TOPICS).unwrap())
        } else if path.starts_with(MESSAGES) {
            let rows = self.rows.lock().unwrap();
            if let Some(id) = path.strip_prefix(MESSAGES).filter(|id| !id.is_empty()) {
                let row = rows
                    .iter()
                    .find(|row| row["user_uuid"] == user && row["uuid"] == id);
                return Some(row.map_or_else(
                    || json_response(StatusCode::NOT_FOUND, Value::Null),
                    |row| json_response(StatusCode::OK, row.clone()),
                ));
            }
            let ids = request
                .uri()
                .query()
                .unwrap_or_default()
                .split('&')
                .filter_map(|pair| pair.strip_prefix("uuid="))
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                let fail = self.fail_next_exact.swap(false, Ordering::SeqCst);
                self.exact_queries.fetch_add(1, Ordering::SeqCst);
                if fail {
                    return Some(json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null));
                }
            }
            let scope = query_value(request, "topic_uuid");
            let marker = query_value(request, "page_marker");
            let asc = query_value(request, "sort_dir") == Some("asc");
            let unread_only = query_value(request, "read") == Some("false");
            let mut rows = rows
                .iter()
                .filter(|row| row["user_uuid"] == user)
                .filter(|row| ids.is_empty() || ids.contains(&row["uuid"].as_str().unwrap()))
                .filter(|row| scope.is_none_or(|topic| row["topic_uuid"] == topic))
                .filter(|row| !unread_only || row["read"] == false)
                .filter(|row| {
                    let id = row["uuid"].as_str().unwrap();
                    marker.is_none_or(|marker| if asc { id > marker } else { id < marker })
                })
                .cloned()
                .collect::<Vec<_>>();
            if !asc {
                rows.reverse();
            }
            json!(rows)
        } else {
            return None;
        };
        Some(json_response(StatusCode::OK, body))
    }
}

/// Доставляет события через HTTPS/WSS, нажимает последнюю цель и проверяет точный отзыв.
#[gpui::test]
fn notification_groups_follow_confirmed_reads_and_logout(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let executor = cx.executor();
    let server = Server::serve(Received {
        notification_groups: Some(Fixture::new()),
        ..Received::default()
    });
    let wire = server.state.notification_groups.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    let commands = |ui: &VisualTestContext| {
        ui.read(|app| client.read(app).notification_groups.commands.clone())
    };
    until(
        ui,
        "два подключения готовы, в окне выбран A",
        |ui| {
            server.state.ready.load(Ordering::SeqCst) == 2
                && ui.read(|app| {
                    let shell = &client.read(app).shell;
                    shell.accounts().len() == 2
                        && shell
                            .selected()
                            .is_some_and(|session| session.owner.account_id == a_id)
                })
        },
    );

    wire.publish(PEER, CHANNEL_TOPIC, FIRST, 2);
    wire.publish(PEER, CHANNEL_TOPIC, FIRST, 3);
    wire.publish(PEER, CHANNEL_TOPIC, SECOND, 4);
    wire.publish(PEER, CHANNEL_DEFAULT, ANOTHER_TOPIC, 5);
    until(
        ui,
        "группы обеих тем дошли до системного адаптера",
        |ui| commands(ui).len() >= 3,
    );
    assert_eq!(wire.exact_queries.load(Ordering::SeqCst), 0);
    let shown = commands(ui);
    let [
        NotificationCommand::Show(first_group, first_click),
        NotificationCommand::Show(replaced, latest_click),
        NotificationCommand::Show(other_group, _),
    ] = shown.as_slice()
    else {
        panic!("Ожидается показ, замена и отдельная тема");
    };
    assert_eq!(first_group, replaced);
    assert_ne!(first_group, other_group);
    assert_eq!(first_click.target.message_id, FIRST.to_string());
    assert_eq!(latest_click.target.message_id, SECOND.to_string());
    assert_eq!(latest_click.target.context.account_id, b_id);

    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_action(ShellAction::NotificationClicked(latest_click.clone()), cx);
        });
    });
    until(
        ui,
        "нажатие открывает второе сообщение в точной теме B",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .shell
                    .conversation()
                    .is_some_and(|address| {
                        address.route.owner.account_id == b_id
                            && address.route.scope.topic_id == Some(CHANNEL_TOPIC.parse().unwrap())
                            && address.route.entry == ChatEntry::Around(SECOND)
                    })
            })
        },
    );
    let b_session = ui.read(|app| client.read(app).shell.selected().unwrap().clone());
    assert_eq!(commands(ui).len(), 3);

    wire.publish(USER, CHANNEL_TOPIC, ANOTHER_OWNER, 2);
    until(ui, "тема A не заменяет тему B", |ui| {
        commands(ui).len() >= 4
    });
    let NotificationCommand::Show(other_owner, _) = &commands(ui)[3] else {
        panic!("Второй вход должен получить отдельный баннер");
    };
    assert_ne!(first_group, other_owner);

    wire.mark_read(FIRST, 6);
    let address = ui.read(|app| client.read(app).shell.conversation().unwrap().clone());
    until(
        ui,
        "флаг первого сообщения подтверждён",
        |_| super::read_boundary::stored_read(&runtime, &address, FIRST.as_u128()) == Some(true),
    );
    assert_eq!(commands(ui).len(), 4);
    click_account_button(&client, ui, &a_id);
    until(ui, "тема B уходит в фон", |ui| {
        ui.read(|app| {
            let shell = &client.read(app).shell;
            shell
                .selected()
                .is_some_and(|session| session.owner.account_id == a_id)
                && shell.conversation().is_none()
        })
    });
    wire.fail_next_exact.store(true, Ordering::SeqCst);
    wire.publish_topic_read(PEER, CHANNEL_TOPIC, 7);
    until(
        ui,
        "счётчик запускает временно недоступную сверку",
        |_| wire.exact_queries.load(Ordering::SeqCst) == 1,
    );
    assert_eq!(commands(ui).len(), 4);
    until(
        ui,
        "после отказа сверка всё ещё видит непрочитанный UUID",
        |_| {
            executor.advance_clock(Duration::from_millis(50));
            wire.exact_queries.load(Ordering::SeqCst) >= 2
        },
    );
    assert_eq!(commands(ui).len(), 4);
    // Серверная проекция догоняет журнал без дополнительного события.
    wire.project_read(SECOND);
    until(
        ui,
        "очередная сверка снимает только прочитанную группу",
        |ui| {
            executor.advance_clock(Duration::from_millis(50));
            wire.exact_queries.load(Ordering::SeqCst) >= 3 && commands(ui).len() >= 5
        },
    );
    assert!(matches!(&commands(ui)[4], NotificationCommand::Remove(group) if group == first_group));

    futures::executor::block_on(runtime.logout(b_session)).unwrap();
    until(
        ui,
        "выход снимает оставшийся баннер B",
        |ui| commands(ui).len() >= 6,
    );
    let finished = commands(ui);
    assert_eq!(finished.len(), 6);
    assert!(matches!(&finished[5], NotificationCommand::Remove(group) if group == other_group));
    // Событие темы может опередить показ первого баннера этой темы.
    let before = wire.exact_queries.load(Ordering::SeqCst);
    wire.publish_topic_read(USER, CHANNEL_DEFAULT, 3);
    wire.publish(USER, CHANNEL_DEFAULT, AFTER_READ_HINT, 4);
    until(
        ui,
        "сигнал до показа запускает сверку нового баннера",
        |ui| wire.exact_queries.load(Ordering::SeqCst) > before && commands(ui).len() >= 7,
    );
    let NotificationCommand::Show(hinted, _) = &commands(ui)[6] else {
        panic!("Ожидается новый баннер темы A");
    };
    wire.project_read(AFTER_READ_HINT);
    until(
        ui,
        "снятие после сигнала до показа",
        |ui| {
            executor.advance_clock(Duration::from_millis(50));
            commands(ui).len() >= 8
        },
    );
    assert!(matches!(&commands(ui)[7], NotificationCommand::Remove(group) if group == hinted));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
