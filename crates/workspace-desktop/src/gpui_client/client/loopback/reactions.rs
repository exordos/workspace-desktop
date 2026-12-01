//! Проверяет добавление быстрой реакции и снятие через счётчик в окне с локальным HTTPS.

use super::*;

const MESSAGE: &str = "10000000-0000-4000-8000-000000000075";
const REACTION: &str = "10000000-0000-4000-8000-000000000076";
const REACTIONS: &str = "/api/workspace/v1/messenger/message_reactions/";
const BUBBLE: &str = "history-quick-bubble-10000000-0000-4000-8000-000000000075";
const FIRST_EMOJI: &str = "history-quick-reaction-10000000-0000-4000-8000-000000000075-0";
const CHIP: &str = "history-reaction-chip-10000000-0000-4000-8000-000000000075-heart";
const AUTHOR: &str = "10000000-0000-4000-8000-000000000082";
const PARTICIPANT: &str = "10000000-0000-4000-8000-000000000083";
const INCOMPLETE_PARTICIPANT: &str = "10000000-0000-4000-8000-000000000085";
const PEOPLE_PATH: &str = "/api/workspace/v1/users/";

/// Серверная реакция в одном тестовом разговоре.
#[derive(Default)]
pub(super) struct Fixture {
    added: AtomicUsize,          // Сколько команд с быстрым эмодзи дошли через HTTPS.
    removed: AtomicUsize,        // Сколько снятий той же реакции сервер подтвердил.
    people: Option<GroupPeople>, // Позволяет отложить аватар одного участника групповой истории.
}

/// Профили двух разных людей в теме и управляемое чтение фотографии участника реакции.
#[derive(Default)]
struct GroupPeople {
    profile_reads: Mutex<Vec<String>>, // Точные UUID запрошенных профилей.
    history_reads: AtomicUsize,        // Загрузки истории, которых прибытие фото не требует.
    file_reads: AtomicUsize,           // Чтение файла уже началось, даже если его ответ задержан.
    release_photo: tokio::sync::Notify, // Позволяет сначала проверить инициалы.
}

impl GroupPeople {
    /// Перехватывает только синтетические профили, файл фотографии и страницу темы.
    fn handles(request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        (path == MESSAGES && query_value(request, "stream_uuid") == Some(CHANNEL))
            || path == format!("/api/workspace/v1/messenger/files/{AVATAR_FILE}/actions/download")
            || path
                .strip_prefix(PEOPLE_PATH)
                .is_some_and(|id| matches!(id, AUTHOR | PARTICIPANT | INCOMPLETE_PARTICIPANT))
    }

    /// Возвращает разрешённый профиль и независимо задерживает его пиксели.
    async fn respond(&self, request: Request<Incoming>, user: &str) -> Response<Full<Bytes>> {
        assert_eq!(user, USER);
        let path = request.uri().path();
        if path == MESSAGES {
            self.history_reads.fetch_add(1, Ordering::SeqCst);
            let mut row = topic_message(
                user,
                AUTHOR,
                MESSAGE.parse().unwrap(),
                "2026-11-17T10:00:00Z",
                "Сообщение участника группы",
            );
            row["source_name"] = "native".into();
            row["reactions"] = json!({"heart":1, "eyes":3});
            row["reaction_users"] = json!({
                "heart":[PARTICIPANT], "eyes":[INCOMPLETE_PARTICIPANT],
            });
            return json_response(StatusCode::OK, json!([row]));
        }
        if let Some(id) = path.strip_prefix(PEOPLE_PATH) {
            self.profile_reads.lock().unwrap().push(id.to_owned());
            let (name, avatar) = match id {
                AUTHOR => ("Автор темы", None),
                PARTICIPANT => ("Реактор", Some(format!("urn:image:{AVATAR_FILE}"))),
                _ => return json_response(StatusCode::NOT_FOUND, Value::Null),
            };
            return json_response(
                StatusCode::OK,
                json!({"uuid":id,"username":"person","first_name":name,"avatar":avatar}),
            );
        }
        self.file_reads.fetch_add(1, Ordering::SeqCst);
        self.release_photo.notified().await;
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/png")
            .body(Full::new(Bytes::from_static(AVATAR_PNG)))
            .unwrap()
    }
}

impl Fixture {
    /// Ограничивает ответы одной строкой истории и её реакцией.
    pub(super) fn handles(&self, request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        path == MESSAGES
            || path == format!("{MESSAGES}{MESSAGE}")
            || path.starts_with(REACTIONS)
            || (self.people.is_some() && GroupPeople::handles(request))
    }

    /// Отдаёт текущую серверную проекцию и проверяет точный формат команд.
    pub(super) async fn response(
        &self,
        request: Request<Incoming>,
        user: &str,
        peer: &str,
    ) -> Response<Full<Bytes>> {
        if let Some(people) = self
            .people
            .as_ref()
            .filter(|_| GroupPeople::handles(&request))
        {
            return people.respond(request, user).await;
        }
        let selected = self.added.load(Ordering::SeqCst) > self.removed.load(Ordering::SeqCst);
        let reaction = json!({
            "uuid":REACTION, "message_uuid":MESSAGE, "project_id":PROJECT,
            "user_uuid":user, "emoji_name":"heart",
        });
        if request.uri().path() == REACTIONS {
            match *request.method() {
                Method::GET => {
                    assert_eq!(query_value(&request, "message_uuid"), Some(MESSAGE));
                    assert_eq!(query_value(&request, "user_uuid"), Some(user));
                    let rows = if selected { vec![reaction] } else { Vec::new() };
                    return json_response(StatusCode::OK, json!(rows));
                }
                Method::POST => {
                    assert!(!selected);
                    let bytes = request.into_body().collect().await.unwrap().to_bytes();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body, json!({"message_uuid":MESSAGE,"emoji_name":"❤️"}));
                    self.added.fetch_add(1, Ordering::SeqCst);
                    return json_response(StatusCode::CREATED, reaction);
                }
                _ => panic!("Неожиданный метод коллекции реакций"),
            }
        }
        if request.uri().path() == format!("{REACTIONS}{REACTION}") {
            assert_eq!(request.method(), Method::DELETE);
            assert!(selected);
            self.removed.fetch_add(1, Ordering::SeqCst);
            return Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Full::default())
                .unwrap();
        }
        assert_eq!(request.method(), Method::GET);
        let row = json!({
            "uuid":MESSAGE, "stream_uuid":STREAM, "topic_uuid":TOPIC, "project_id":PROJECT,
            "user_uuid":user, "author_uuid":peer, "created_at":"2026-11-17T10:00:00Z",
            "payload":{"kind":"markdown", "content":"Сообщение для проверки быстрых реакций"},
            "reactions": if selected { json!({"heart":1}) } else { json!({}) },
            "reaction_users": if selected { json!({"heart":[user]}) } else { json!({}) },
        });
        let data = if request.uri().path() == MESSAGES {
            json!([row])
        } else {
            row
        };
        json_response(StatusCode::OK, data)
    }
}

/// Видимая тема получает имя автора и фото участника без перечитывания истории.
#[gpui::test]
fn group_history_people_resolve_without_reloading_history(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        reactions: Some(Fixture {
            people: Some(GroupPeople::default()),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let people = server
        .state
        .reactions
        .as_ref()
        .unwrap()
        .people
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "доступна группа", |ui| {
        ui.debug_bounds(CHANNEL_CHEVRON).is_some()
    });
    click(ui, CHANNEL_CHEVRON);
    until(ui, "видна точная тема", |ui| {
        ui.debug_bounds(CHANNEL_TOPIC_ROW).is_some()
    });
    click(ui, CHANNEL_TOPIC_ROW);
    let author: Uuid = AUTHOR.parse().unwrap();
    let message: Uuid = MESSAGE.parse().unwrap();
    const INITIALS: &str =
        "history-reaction-person-10000000-0000-4000-8000-000000000075-heart-0-initials";
    const PHOTO: &str =
        "history-reaction-person-10000000-0000-4000-8000-000000000075-heart-0-photo";
    let single_avatar_is_photo = |ui: &mut VisualTestContext| {
        let view = ui.read(|app| client.read(app).conversation.clone().unwrap());
        ui.update(|_, app| {
            view.update(app, |view, cx| {
                view.tested_single_reaction_avatar_is_photo(message, "heart", cx)
            })
        })
    };
    until(
        ui,
        "имя автора и инициалы участника получены независимо от фотографии",
        |ui| {
            ui.debug_bounds(INITIALS).is_some()
                && single_avatar_is_photo(ui) == Some(false)
                && people.file_reads.load(Ordering::SeqCst) == 1
                && ui.read(|app| {
                    client
                        .read(app)
                        .conversation
                        .as_ref()
                        .unwrap()
                        .read(app)
                        .tested_history_person_name(author)
                        == Some("Автор темы")
                })
        },
    );
    let before = people.history_reads.load(Ordering::SeqCst);
    people.release_photo.notify_one();
    until(
        ui,
        "аватар замещает инициалы без смены строки",
        |ui| ui.debug_bounds(PHOTO).is_some() && single_avatar_is_photo(ui) == Some(true),
    );
    assert_eq!(people.history_reads.load(Ordering::SeqCst), before);
    let queried = people.profile_reads.lock().unwrap();
    assert!(queried.iter().any(|id| id == AUTHOR));
    assert!(queried.iter().any(|id| id == PARTICIPANT));
    assert!(!queried.iter().any(|id| id == INCOMPLETE_PARTICIPANT));
    drop(queried);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Первый эмодзи появляется при наведении, проходит через HTTPS и остаётся на строке до снятия.
#[gpui::test]
fn quick_reaction_toggle_round_trips_through_history(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        reactions: Some(Fixture::default()),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1400.), px(900.)));
    until(
        ui,
        "личка появилась в каталоге",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "отображено подтверждённое сообщение",
        |ui| ui.debug_bounds(BUBBLE).is_some(),
    );
    assert!(ui.debug_bounds(FIRST_EMOJI).is_none());
    let before = ui.debug_bounds(BUBBLE).unwrap();
    ui.simulate_mouse_move(before.center(), None, Modifiers::none());
    until(
        ui,
        "появилась быстрая реакция",
        |ui| ui.debug_bounds(FIRST_EMOJI).is_some(),
    );
    click(ui, FIRST_EMOJI);
    let fixture = server.state.reactions.as_ref().unwrap();
    let message = MESSAGE.parse::<Uuid>().unwrap();
    let confirmed = |ui: &VisualTestContext, selected| {
        ui.read(|app| {
            client.read(app).conversation.as_ref().is_some_and(|view| {
                view.read(app)
                    .tested_reaction_confirmed(message, "heart", selected)
            })
        })
    };
    until(
        ui,
        "подтверждённая реакция с серверным именем видна в истории",
        |ui| {
            fixture.added.load(Ordering::SeqCst) == 1
                && ui.debug_bounds(CHIP).is_some()
                && ui
                    .debug_bounds(BUBBLE)
                    .is_some_and(|bounds| bounds.size.height > before.size.height)
                && confirmed(ui, true)
        },
    );
    let chip = ui.debug_bounds(CHIP).unwrap().center();
    ui.simulate_mouse_move(chip, None, Modifiers::none());
    ui.run_until_parked();
    click(ui, CHIP);
    until(
        ui,
        "сервер получил DELETE по UUID реакции",
        |_| fixture.removed.load(Ordering::SeqCst) == 1,
    );
    until(
        ui,
        "снятие подтверждено в принятой истории",
        |ui| confirmed(ui, false),
    );
    until(
        ui,
        "счётчик исчез из сообщения",
        |ui| {
            ui.debug_bounds(BUBBLE)
                .is_some_and(|bounds| bounds.size.height == before.size.height)
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
