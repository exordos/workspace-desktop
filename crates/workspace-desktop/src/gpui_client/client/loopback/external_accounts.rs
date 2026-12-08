//! Проверяет страницу внешних аккаунтов из профиля через рабочий HTTPS и WebSocket.
//! Сначала описан сервер подключений, затем проверки очереди запросов и смены входа.

mod connect;

use super::super::profile::external_accounts::ExternalAccounts;
use super::*;

pub(super) const PATH: &str = "/api/workspace/v1/messenger/external_accounts/";
const MENU: &str = "profile-external-accounts";
const REFRESH: &str = "profile-external-accounts-refresh";
const NEXT: &str = "profile-external-accounts-next";
const FIRST: &str = "00000000-0000-0000-0000-000000000001";
const SECOND: &str = "00000000-0000-0000-0000-000000000002";
const OTHER: &str = "00000000-0000-0000-0000-000000000003";
const FIRST_ROW: &str = "profile-external-account-00000000-0000-0000-0000-000000000001";
const SECOND_ROW: &str = "profile-external-account-00000000-0000-0000-0000-000000000002";
const OTHER_ROW: &str = "profile-external-account-00000000-0000-0000-0000-000000000003";

/// Управляет снимком и фиксирует точный порядок запросов, дошедших до HTTPS.
pub(super) struct Fixture {
    pub(super) live: broadcast::Sender<RecoverySignal>, // Журнал входа A.
    requests: Mutex<Vec<(&'static str, Option<Uuid>)>>, // Владелец и маркер каждого GET.
    release: Mutex<Option<oneshot::Receiver<()>>>,      // Незаконченный следующий ответ.
    response: Mutex<StatusCode>,                        // HTTP-статус следующего GET.
    second: Mutex<(&'static str, bool)>, // Серверное состояние и отключение второй строки A.
    empty: AtomicBool,                   // Сервер больше не возвращает подтверждённые записи.
    rejected_marker: AtomicBool,         // Сервер отклоняет следующую страницу со старым маркером.
    connect: Option<connect::Fixture>,   // Сервер создания и сверки в тестах записи.
}

impl Fixture {
    /// Готовит по одному подключению на страницу для A и отдельное подключение B.
    fn new() -> Self {
        Self {
            live: broadcast::channel(32).0,
            requests: Mutex::default(),
            release: Mutex::default(),
            response: Mutex::new(StatusCode::OK),
            second: Mutex::new(("active", false)),
            empty: AtomicBool::new(false),
            rejected_marker: AtomicBool::new(false),
            connect: None,
        }
    }

    /// Обрабатывает старый маршрут списка и дополнительные маршруты при проверке POST.
    pub(super) fn handles(&self, path: &str) -> bool {
        path == PATH
            || self
                .connect
                .as_ref()
                .is_some_and(|fixture| fixture.handles(path))
    }

    /// Проверяет форму запроса и отдаёт снимок той версии, с которой началось чтение.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        user: &'static str,
    ) -> Response<Full<Bytes>> {
        if let Some(fixture) = &self.connect {
            return fixture.respond(request, user).await;
        }
        let request = &request;
        assert_eq!(*request.method(), Method::GET);
        assert_eq!(query_value(request, "provider"), Some("zulip"));
        assert_eq!(query_value(request, "page_limit"), Some("50"));
        assert_eq!(query_value(request, "sort_key"), Some("uuid"));
        assert_eq!(query_value(request, "sort_dir"), Some("asc"));
        let marker =
            query_value(request, "page_marker").map(|value| value.parse::<Uuid>().unwrap());
        let release = self.release.lock().unwrap().take();
        let response = self.snapshot(user, marker);
        self.requests.lock().unwrap().push((user, marker));
        if let Some(release) = release {
            let _ = release.await;
        }
        response
    }

    /// Возвращает данные по владельцу, текущей странице и состоянию сервера.
    fn snapshot(&self, user: &str, marker: Option<Uuid>) -> Response<Full<Bytes>> {
        let status = *self.response.lock().unwrap();
        if status != StatusCode::OK {
            return json_response(status, json!({}));
        }
        if self.empty.load(Ordering::SeqCst) {
            return json_response(status, json!([]));
        }
        if user == PEER {
            assert!(marker.is_none());
            return json_response(status, json!([row(OTHER, "active", false)]));
        }
        if let Some(marker) = marker {
            assert_eq!(marker, FIRST.parse::<Uuid>().unwrap());
            if self.rejected_marker.load(Ordering::SeqCst) {
                return json_response(StatusCode::BAD_REQUEST, json!({}));
            }
            let (state, disabled) = *self.second.lock().unwrap();
            return json_response(status, json!([row(SECOND, state, disabled)]));
        }
        let mut response = json_response(status, json!([row(FIRST, "active", false)]));
        response
            .headers_mut()
            .insert("X-Pagination-Marker", FIRST.parse().unwrap());
        response
    }

    /// Держит один ответ, пока тест проверяет действия на открытой странице.
    fn hold_next(&self) -> oneshot::Sender<()> {
        let (send, receive) = oneshot::channel();
        assert!(self.release.lock().unwrap().replace(receive).is_none());
        send
    }

    /// Считает запросы вместе с теми, которые ещё ждут выдачи ответа.
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// Отправляет подтверждаемый журналом сигнал перечитать внешний аккаунт.
    fn emit(&self, version: u64) {
        self.emit_account(version, SECOND);
    }

    /// Отправляет изменение указанного подключения для того же владельца.
    fn emit_account(&self, version: u64, account: &str) {
        let sent = self.live.send(RecoverySignal::Event(json!({
            "schema_version": 1, "uuid": Uuid::new_v4(),
            "epoch_generation": "local", "epoch_version": version,
            "object_type": "external_account", "action": "updated",
            "project_id": PROJECT, "user_uuid": USER,
            "payload": {
                "kind": "external_account.updated", "uuid": account,
                "snapshot": {
                    "uuid": account, "project_id": PROJECT, "provider": "zulip"
                }
            }
        })));
        assert!(sent.is_ok(), "WSS должен слушать журнал входа A");
    }
}

/// Формирует снимок списка такого же вида, как публичный Workspace API.
fn row(uuid: &str, status: &str, disabled: bool) -> Value {
    json!({
        "uuid": uuid, "project_id": PROJECT, "provider": "zulip",
        "status": status, "disabled": disabled,
        "settings": {"server_url": "https://zulip.example"}
    })
}

/// Проверяет, что настоящий WSS-кадр уже зафиксирован в SQLite.
fn committed(runtime: &RuntimeClient, owner: &OwnerContext, version: u64) -> bool {
    let owner = owner.clone();
    futures::executor::block_on(runtime.request(move |services| async move {
        services
            .sync
            .cursor(&owner, workspace_core::messenger::SOURCE_ID)
            .unwrap()
            .is_some_and(|cursor| cursor.epoch_version >= version)
    }))
    .unwrap()
}

/// Поднимает рабочее окно с тестовым HTTPS, готовым каталогом и двумя сохранёнными входами.
fn open_window<'a>(
    cx: &'a mut TestAppContext,
    profile: &std::path::Path,
    server: &Server,
    zulip_connect_pilot: bool,
) -> (
    Entity<Client>,
    &'a mut VisualTestContext,
    RuntimeClient,
    OwnerContext,
    AccountId,
) {
    cx.update(bind_keys);
    let primary = saved_account(server, USER, Uuid::nil());
    let other = saved_account(server, PEER, PEER.parse().unwrap());
    let owner = primary.context.clone();
    let other_id = other.context.account_id.clone();
    JsonAccountStore::open(profile)
        .unwrap()
        .save(&other)
        .unwrap();
    let (runtime, events) = start_runtime(profile, primary);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(owner.account_id.clone()),
                zulip_connect_pilot,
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
        "каталог и WSS обоих аккаунтов готовы",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );
    // Готовность приходит через WSS. Курсор второго кадра подтверждает обработку начала потока.
    server.state.external_accounts.as_ref().unwrap().emit(2);
    until(
        ui,
        "стартовый WSS-кадр на диске",
        |_| committed(&runtime, &owner, 2),
    );
    (client, ui, runtime, owner, other_id)
}

/// Открывает список через штатную кнопку аккаунта в рабочем окне.
fn open_accounts(ui: &mut VisualTestContext) {
    click(ui, "workspace-profile-trigger");
    ui.run_until_parked();
    click(ui, MENU);
}

/// Проверяет верхнюю страницу по живому стеку, где скрытый слой недоступен.
fn displayed_page(
    ui: &VisualTestContext,
    client: &Entity<Client>,
) -> Option<Entity<ExternalAccounts>> {
    ui.read(|app| {
        client
            .read(app)
            .right_panel
            .read(app)
            .tested_active_view::<ExternalAccounts>()
    })
}

/// Сверяет IDs открытого снимка после завершённого запроса.
fn page_has_rows(ui: &VisualTestContext, client: &Entity<Client>, expected: &[&str]) -> bool {
    let ids = displayed_page(ui, client)
        .and_then(|view| ui.read(|app| view.read(app).tested_idle_rows()));
    ids.is_some_and(|ids| {
        ids.len() == expected.len()
            && ids
                .iter()
                .zip(expected)
                .all(|(id, expected)| *id == expected.parse::<Uuid>().unwrap())
    })
}

/// Проверяет предел одного GET, одну отложенную сверку и отсутствие загрузок скрытой страницы.
#[gpui::test]
fn external_accounts_realtime_coalesces_reads_and_preserves_page(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::new()),
        ..Received::default()
    });
    let fixture = server.state.external_accounts.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, owner, _) = open_window(cx, profile.path(), &server, false);

    open_accounts(ui);
    until(ui, "первая страница открыта", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });
    click(ui, NEXT);
    until(ui, "вторая страница открыта", |ui| {
        ui.debug_bounds(SECOND_ROW).is_some()
    });
    assert_eq!(fixture.count(), 2);

    let held = fixture.hold_next();
    *fixture.second.lock().unwrap() = ("syncing", false);
    fixture.emit(3);
    until(
        ui,
        "WSS запустил сверку текущей страницы",
        |_| {
            clock.advance_clock(Duration::from_millis(300));
            fixture.count() == 3
        },
    );

    *fixture.second.lock().unwrap() = ("active", true);
    for version in 4..=19 {
        fixture.emit(version);
    }
    until(
        ui,
        "пачка событий уже зафиксирована",
        |_| committed(&runtime, &owner, 19),
    );
    click(ui, REFRESH);
    clock.advance_clock(Duration::from_millis(600));
    ui.run_until_parked();
    assert_eq!(
        fixture.count(),
        3,
        "пока GET не закончен, новая сверка не начинается"
    );
    held.send(()).unwrap();
    until(
        ui,
        "последняя сверка показала отключение",
        |ui| {
            clock.advance_clock(Duration::from_millis(300));
            ui.debug_bounds("desktop.externalAccounts.disabled")
                .is_some()
        },
    );
    assert!(ui.debug_bounds(SECOND_ROW).is_some());
    let marker = Some(FIRST.parse().unwrap());
    assert_eq!(
        *fixture.requests.lock().unwrap(),
        [(USER, None), (USER, marker), (USER, marker), (USER, marker)]
    );

    click(ui, "workspace-profile-trigger");
    ui.run_until_parked();
    assert!(displayed_page(ui, &client).is_none());
    fixture.emit(20);
    until(
        ui,
        "кадр прошёл во время скрытия",
        |_| committed(&runtime, &owner, 20),
    );
    clock.advance_clock(Duration::from_millis(600));
    ui.run_until_parked();
    assert_eq!(fixture.count(), 4);

    click(ui, "workspace-profile-trigger");
    until(
        ui,
        "возврат сверил ту же страницу",
        |ui| fixture.count() == 5 && page_has_rows(ui, &client, &[SECOND]),
    );
    assert_eq!(
        fixture.requests.lock().unwrap().last(),
        Some(&(USER, marker))
    );

    click(ui, REFRESH);
    until(
        ui,
        "ручное обновление сохранило страницу",
        |ui| fixture.count() == 6 && page_has_rows(ui, &client, &[SECOND]),
    );
    assert_eq!(
        fixture.requests.lock().unwrap().last(),
        Some(&(USER, marker))
    );

    fixture.rejected_marker.store(true, Ordering::SeqCst);
    fixture.emit(21);
    until(
        ui,
        "отклонённый маркер заменён первой страницей",
        |ui| {
            clock.advance_clock(Duration::from_millis(300));
            page_has_rows(ui, &client, &[FIRST])
        },
    );
    assert_eq!(
        &fixture.requests.lock().unwrap()[6..],
        &[(USER, marker), (USER, None)]
    );
    click(ui, "profile-back");
    ui.run_until_parked();
    assert!(displayed_page(ui, &client).is_none());
    fixture.emit(22);
    until(
        ui,
        "кадр прошёл после возврата в профиль",
        |_| committed(&runtime, &owner, 22),
    );
    clock.advance_clock(Duration::from_millis(600));
    ui.run_until_parked();
    assert_eq!(fixture.count(), 8);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет изоляцию позднего ответа, потерю прав и пустой список после ручного повтора.
#[gpui::test]
fn external_accounts_drops_old_owner_and_handles_access_errors(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::new()),
        ..Received::default()
    });
    let fixture = server.state.external_accounts.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _, other) = open_window(cx, profile.path(), &server, false);

    let held = fixture.hold_next();
    open_accounts(ui);
    until(
        ui,
        "ответ A ожидает закрытия страницы",
        |_| fixture.count() == 1,
    );
    click_account(&client, ui, &other);
    assert!(displayed_page(ui, &client).is_none());
    open_accounts(ui);
    until(
        ui,
        "видно только подключение B",
        |ui| ui.debug_bounds(OTHER_ROW).is_some(),
    );
    let _ = held.send(());
    ui.run_until_parked();
    assert!(page_has_rows(ui, &client, &[OTHER]));

    *fixture.response.lock().unwrap() = StatusCode::SERVICE_UNAVAILABLE;
    click(ui, REFRESH);
    until(
        ui,
        "временный сбой оставил последнюю страницу",
        |ui| {
            ui.debug_bounds("desktop.externalAccounts.unavailable")
                .is_some()
        },
    );
    assert!(page_has_rows(ui, &client, &[OTHER]));

    *fixture.response.lock().unwrap() = StatusCode::FORBIDDEN;
    click(ui, "profile-external-accounts-retry");
    until(
        ui,
        "отказ в доступе убрал прошлый снимок",
        |ui| {
            ui.debug_bounds("desktop.externalAccounts.forbidden")
                .is_some()
        },
    );
    assert!(page_has_rows(ui, &client, &[]));

    *fixture.response.lock().unwrap() = StatusCode::NOT_IMPLEMENTED;
    click(ui, "profile-external-accounts-retry");
    until(
        ui,
        "несовместимость выделена отдельно от отказа в доступе",
        |ui| {
            ui.debug_bounds("desktop.externalAccounts.unsupported")
                .is_some()
        },
    );

    *fixture.response.lock().unwrap() = StatusCode::OK;
    fixture.empty.store(true, Ordering::SeqCst);
    click(ui, "profile-external-accounts-retry");
    until(
        ui,
        "доступный пустой список показан после повтора",
        |ui| ui.debug_bounds("profile-external-accounts-empty").is_some(),
    );
    click(ui, "profile-back");
    ui.run_until_parked();
    assert!(ui.debug_bounds("profile-root-page").is_some());
    press_enter(ui);
    until(
        ui,
        "фокус вернулся к строке и открыл её клавиатурой",
        |ui| displayed_page(ui, &client).is_some(),
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
