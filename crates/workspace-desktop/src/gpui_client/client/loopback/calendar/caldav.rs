//! Проверяет подключение CalDAV через штатный экран и локальный HTTPS сервер.

use crate::gpui_client::calendar::{CalendarCaldavError, CalendarCaldavStatus};

use super::*;

pub(super) const ACCOUNTS: &str = "/api/workspace/v1/external_accounts/";
pub(super) const CALENDAR: u128 = 4_300;
pub(super) const EVENT: u128 = 5_300;
const URL: &str = "https://calendar.example.test/dav";
const LOGIN: &str = "fixture-user";
const PASSWORD: &str = "fixture-password";

/// Управляет исходом создания и первым импортом тестового провайдера.
#[derive(Default)]
pub(super) struct Fixture {
    posts: Mutex<Vec<Uuid>>,     // UUID всех отправленных запросов A.
    record: Mutex<Option<Uuid>>, // Созданное подключение A.
    active: AtomicBool,          // Тест завершил импорт записи.
    forbid: bool,                // Сервер отказывает в чтении и создании.
    lose_first: bool,            // Первый ответ не подтверждает создание.
    delay_first: Mutex<Option<oneshot::Receiver<()>>>, // Первый запрос ждёт переключения аккаунта.
}

impl Fixture {
    /// Возвращает источник импортированного календаря только для владельца.
    pub(super) fn imported(&self, owner: &str) -> Option<Uuid> {
        (owner == USER && self.active.load(Ordering::SeqCst))
            .then(|| *self.record.lock().unwrap())
            .flatten()
    }

    /// Обслуживает подтверждение по UUID, фильтр списка и отправку синтетических реквизитов.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        let path = request.uri().path();
        if self.forbid {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error_description": PASSWORD}),
            );
        }
        let record = if owner == USER {
            *self.record.lock().unwrap()
        } else {
            assert_eq!(owner, PEER);
            None
        };
        match request.method().clone() {
            Method::GET if path == ACCOUNTS => {
                assert_eq!(query_value(&request, "provider"), Some("caldav"));
                json_response(
                    StatusCode::OK,
                    json!(
                        record
                            .into_iter()
                            .map(|id| self.row(id))
                            .collect::<Vec<_>>()
                    ),
                )
            }
            Method::GET => {
                let id = path[ACCOUNTS.len()..].parse().unwrap();
                if record == Some(id) {
                    json_response(StatusCode::OK, self.row(id))
                } else {
                    json_response(StatusCode::NOT_FOUND, json!({"type": "RecordNotFound"}))
                }
            }
            Method::POST if path == ACCOUNTS => {
                assert_eq!(owner, USER);
                let body = request.into_body().collect().await.unwrap().to_bytes();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let id = body["uuid"].as_str().unwrap().parse::<Uuid>().unwrap();
                assert!(!id.is_nil());
                assert_eq!(
                    body,
                    json!({
                        "uuid": id, "provider": "caldav",
                        "settings": {"url": URL, "username": LOGIN, "password": PASSWORD},
                    })
                );
                let first = {
                    let mut posts = self.posts.lock().unwrap();
                    posts.push(id);
                    posts.len() == 1
                };
                if first {
                    let wait = self.delay_first.lock().unwrap().take();
                    if let Some(wait) = wait {
                        let _ = wait.await;
                    }
                    if self.lose_first {
                        return json_response(StatusCode::BAD_GATEWAY, json!({}));
                    }
                }
                *self.record.lock().unwrap() = Some(id);
                json_response(StatusCode::CREATED, self.row(id))
            }
            method => panic!("Неожиданный метод внешнего подключения: {method}"),
        }
    }

    /// Формирует минимальный ответ backend 3.4.2 с тестовой утечкой для проверки фильтрации.
    fn row(&self, id: Uuid) -> Value {
        let status = if self.active.load(Ordering::SeqCst) {
            "active"
        } else {
            "new"
        };
        json!({
            "uuid": id, "project_id": PROJECT, "provider": "caldav", "disabled": false,
            "capabilities": ["calendar"], "status": status, "error_description": PASSWORD,
            "settings": {"url": URL, "username": LOGIN, "password": PASSWORD},
        })
    }
}

/// Открывает форму штатным действием и вводит синтетические реквизиты в видимые поля.
fn enter_credentials(ui: &mut VisualTestContext) {
    for (selector, value) in [
        ("calendar-caldav-url", URL),
        ("calendar-caldav-username", LOGIN),
        ("calendar-caldav-password", PASSWORD),
    ] {
        click(ui, selector);
        ui.simulate_input(value);
    }
    ui.run_until_parked();
}

/// Открывает календарь через верхнюю панель, после чего ждёт вход в подключения.
fn open_connections(ui: &mut VisualTestContext) {
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "кнопка подключений в календаре",
        |ui| ui.debug_bounds("calendar-caldav-open").is_some(),
    );
    click(ui, "calendar-caldav-open");
    until(ui, "поля подключения CalDAV", |ui| {
        ui.debug_bounds("calendar-caldav-password").is_some()
    });
}

/// Запускает рабочее окно на локальном профиле и ожидает готовность тестового аккаунта.
fn window<'a>(
    cx: &'a mut TestAppContext,
    server: &Server,
    profile: &std::path::Path,
    two_accounts: bool,
) -> (Entity<Client>, &'a mut VisualTestContext, RuntimeClient) {
    cx.update(bind_keys);
    let account = saved_account(server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = if two_accounts {
        start_with_two_accounts(
            profile,
            account,
            saved_account(server, PEER, PEER.parse().unwrap()),
        )
    } else {
        start_runtime(profile, account)
    };
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(account_id),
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
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "готовый вход в тестовый Workspace",
        |ui| {
            ui.debug_bounds(CHAT_ROW).is_some()
                && (!two_accounts || server.state.ready.load(Ordering::SeqCst) >= 2)
        },
    );
    (client, ui, runtime)
}

/// Показывает серверный New, после ручного обновления применяет Active и импорт текущего периода.
#[gpui::test]
fn caldav_connects_and_refreshes_imported_calendar(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(super::Fixture {
            caldav: Some(Fixture::default()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let fixture = server
        .state
        .calendar
        .as_ref()
        .unwrap()
        .caldav
        .as_ref()
        .unwrap();
    let (client, ui, runtime) = window(cx, &server, profile.path(), false);
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "текущее расписание загружено до импорта",
        |ui| {
            ui.read(|app| {
                client.read(app).calendar.as_ref().is_some_and(|page| {
                    let state = page.read(app).tested_state();
                    state.load == LoadState::Ready && !state.events.is_empty()
                })
            })
        },
    );
    let (date, mode, old_calendar) = ui.read(|app| {
        let state = client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state();
        (state.current_date, state.mode, state.calendars[0].id)
    });
    let old_selector: &'static str =
        Box::leak(format!("calendar-row-{old_calendar}").into_boxed_str());
    click(ui, old_selector);
    click(ui, "calendar-caldav-open");
    enter_credentials(ui);
    click(ui, "calendar-caldav-submit");
    until(
        ui,
        "новое подключение видно до импорта",
        |ui| {
            ui.read(|app| client.read(app).calendar.as_ref().is_some_and(|page| {
            let state = page.read(app).tested_caldav();
            matches!(state.connections.as_slice(), [connection] if matches!(connection.status, CalendarCaldavStatus::New))
        }))
        },
    );
    let id = fixture.record.lock().unwrap().unwrap();
    let status_selector: &'static str =
        Box::leak(format!("calendar-caldav-status-{id}").into_boxed_str());
    assert!(ui.debug_bounds(status_selector).is_some());
    fixture.active.store(true, Ordering::SeqCst);
    click(ui, "calendar-caldav-refresh");
    until(
        ui,
        "активное подключение, импортированный календарь и событие",
        |ui| {
            ui.read(|app| {
            let client = client.read(app);
            let page = client.calendar.as_ref().unwrap().read(app);
            let state = page.tested_state();
            matches!(page.tested_caldav().connections.as_slice(), [connection] if matches!(connection.status, CalendarCaldavStatus::Active))
                && state.calendars.iter().any(|source| source.id == Uuid::from_u128(CALENDAR))
                && state.events.iter().any(|event| event.calendar_id == Uuid::from_u128(CALENDAR))
                && state.calendars.iter().any(|source| source.id == old_calendar && !source.visible)
                && state.load == LoadState::Ready && state.current_date == date && state.mode == mode
        })
        },
    );
    click(ui, "calendar-caldav-close");
    let source: &'static str =
        Box::leak(format!("calendar-row-{}", Uuid::from_u128(CALENDAR)).into_boxed_str());
    let imported = ui.read(|app| {
        let state = client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state();
        let range = crate::gpui_client::calendar::visible_range(date, mode);
        state
            .events
            .iter()
            .find(|event| {
                event.calendar_id == Uuid::from_u128(CALENDAR)
                    && event.starts_at.date() >= range.start
                    && event.starts_at.date() < range.end_exclusive
            })
            .unwrap()
            .id
    });
    let event: &'static str = Box::leak(format!("calendar-week-event-{imported}").into_boxed_str());
    until(
        ui,
        "импорт виден в списке календарей и сетке недели",
        |ui| ui.debug_bounds(source).is_some() && ui.debug_bounds(event).is_some(),
    );
    assert_eq!(fixture.posts.lock().unwrap().as_slice(), [id]);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Отказ API виден в форме, а обычное расписание продолжает работать.
#[gpui::test]
fn caldav_denial_does_not_break_schedule(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(super::Fixture {
            caldav: Some(Fixture {
                forbid: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime) = window(cx, &server, profile.path(), false);
    open_connections(ui);
    until(
        ui,
        "отказ в чтении подключений",
        |ui| {
            ui.debug_bounds("calendar-caldav-load-message").is_some()
                && ui.read(|app| {
                    let page = client.read(app).calendar.as_ref().unwrap().read(app);
                    matches!(page.tested_caldav().load, Some(LoadState::Error(_)))
                        && page.tested_state().load == LoadState::Ready
                        && !page.tested_state().events.is_empty()
                })
        },
    );
    enter_credentials(ui);
    click(ui, "calendar-caldav-submit");
    until(
        ui,
        "отказ в создании показан рядом с формой",
        |ui| ui.debug_bounds("calendar-caldav-forbidden").is_some(),
    );
    assert!(ui.read(|app| {
        client
            .read(app)
            .calendar_attempts
            .values()
            .all(|attempt| !attempt.needs_reconcile())
    }));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Переживает двойное нажатие, уход из формы и смену аккаунта с тем же UUID попытки A.
#[gpui::test]
fn caldav_keeps_unknown_uuid_across_form_and_account_switch(cx: &mut TestAppContext) {
    let (release, wait) = oneshot::channel();
    let server = Server::serve(Received {
        calendar: Some(super::Fixture {
            caldav: Some(Fixture {
                lose_first: true,
                delay_first: Mutex::new(Some(wait)),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let fixture = server
        .state
        .calendar
        .as_ref()
        .unwrap()
        .caldav
        .as_ref()
        .unwrap();
    let (client, ui, runtime) = window(cx, &server, profile.path(), true);
    open_connections(ui);
    enter_credentials(ui);
    click(ui, "calendar-caldav-submit");
    until(
        ui,
        "первый POST удерживается сервером",
        |_| fixture.posts.lock().unwrap().len() == 1,
    );
    click(ui, "calendar-caldav-submit");
    click(ui, "calendar-caldav-close");
    click(ui, "calendar-caldav-open");
    assert!(ui.debug_bounds("calendar-caldav-creating").is_some());
    let b = account_id_for(&server, PEER);
    click_account(&client, ui, &b);
    open_connections(ui);
    let _ = release.send(());
    until(
        ui,
        "подключения B загружены без попытки A",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                let state = client.calendar.as_ref().unwrap().read(app).tested_caldav();
                state.load == Some(LoadState::Ready)
                    && state.connections.is_empty()
                    && state.create_error.is_none()
            })
        },
    );
    let a = account_id_for(&server, USER);
    click_account(&client, ui, &a);
    open_connections(ui);
    until(
        ui,
        "неопределённая попытка принадлежит прежнему входу A",
        |ui| {
            ui.debug_bounds("calendar-caldav-unknown").is_some()
                && ui.read(|app| {
                    let client = client.read(app);
                    matches!(
                        client
                            .calendar
                            .as_ref()
                            .unwrap()
                            .read(app)
                            .tested_caldav()
                            .create_error,
                        Some(CalendarCaldavError::Unknown)
                    )
                })
        },
    );
    assert_eq!(fixture.posts.lock().unwrap().len(), 1);
    enter_credentials(ui);
    click(ui, "calendar-caldav-submit");
    until(
        ui,
        "ручной повтор подтвердил создание",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                client
                    .calendar
                    .as_ref()
                    .unwrap()
                    .read(app)
                    .tested_caldav()
                    .connections
                    .len()
                    == 1
                    && client
                        .calendar_attempts
                        .values()
                        .all(|attempt| !attempt.needs_reconcile())
            })
        },
    );
    let posts = fixture.posts.lock().unwrap();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0], posts[1]);
    drop(posts);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
