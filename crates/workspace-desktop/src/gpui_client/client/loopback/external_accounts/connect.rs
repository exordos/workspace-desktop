//! Проверяет подключение Zulip через штатный диалог, HTTPS, SQLite и журнал Workspace.

use super::*;

const CORRECT_ADDRESS: &str = "https://zulip.example/team";
const EMAIL: &str = "test@example.invalid";
const KEY: &str = "mock-zulip-key";
const CANONICAL: &str = "/api/workspace/v1/external_accounts/";
const OPEN: &str = "profile-external-accounts-connect";
const PROVIDER: &str = "zulip-connect-provider";
const ADDRESS: &str = "zulip-connect-address";
const EMAIL_FIELD: &str = "zulip-connect-email";
const KEY_FIELD: &str = "zulip-connect-key";
const CONSENT: &str = "zulip-connect-consent";
const SUBMIT: &str = "zulip-connect-submit";

/// Дополняет тест списка поведением POST и точного GET для сверки.
pub(super) struct Fixture {
    disposition: StatusCode, // Ответ POST. 503 допускает запись с неизвестным результатом.
    list_status: Mutex<StatusCode>, // Право чтения проверяется отдельно от права создания.
    posts: AtomicUsize,      // Число команд, которые реально получил HTTP-сервер.
    exact_reads: AtomicUsize, // Число точных чтений для сверки отправленного UUID.
    reply: Mutex<Option<oneshot::Receiver<()>>>, // Управляемая задержка ответа записи.
    account: Mutex<Option<Uuid>>, // Подключение пользователя A, записанное на сервере.
    readable: AtomicBool,    // Запись стала видна авторитетному GET.
    status: Mutex<&'static str>, // Безопасный серверный статус подключения.
}

impl Fixture {
    /// Запускает начально пустой список и подготавливает нужный исход POST.
    fn scenario(disposition: StatusCode) -> super::Fixture {
        super::Fixture {
            connect: Some(Self {
                disposition,
                list_status: Mutex::new(StatusCode::OK),
                posts: AtomicUsize::new(0),
                exact_reads: AtomicUsize::new(0),
                reply: Mutex::default(),
                account: Mutex::default(),
                readable: AtomicBool::new(disposition == StatusCode::CREATED),
                status: Mutex::new("new"),
            }),
            ..super::Fixture::new()
        }
    }

    /// Проверяет, относится ли путь к публичной коллекции или точному чтению UUID.
    pub(super) fn handles(&self, path: &str) -> bool {
        path.starts_with(CANONICAL) || path.starts_with(PATH)
    }

    /// Выполняет запись или возвращает снимок, видимый токену текущего владельца.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        user: &'static str,
    ) -> Response<Full<Bytes>> {
        if *request.method() == Method::POST {
            assert_eq!(request.uri().path(), CANONICAL);
            assert_eq!(user, USER);
            let body = request.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["provider"], "zulip");
            assert_eq!(body["settings"]["server_url"], CORRECT_ADDRESS);
            assert_eq!(body["settings"]["email"], EMAIL);
            assert_eq!(body["settings"]["api_key"], KEY);
            let id: Uuid = body["uuid"].as_str().unwrap().parse().unwrap();
            let reply = self.reply.lock().unwrap().take();
            if matches!(
                self.disposition,
                StatusCode::CREATED | StatusCode::SERVICE_UNAVAILABLE
            ) {
                *self.account.lock().unwrap() = Some(id);
            }
            self.posts.fetch_add(1, Ordering::SeqCst);
            if let Some(reply) = reply {
                let _ = reply.await;
            }
            return match self.disposition {
                StatusCode::CREATED => json_response(StatusCode::CREATED, self.public_account(id)),
                status => json_response(status, json!({})),
            };
        }
        assert_eq!(*request.method(), Method::GET);
        let path = request.uri().path();
        let relative = path
            .strip_prefix(CANONICAL)
            .or_else(|| path.strip_prefix(PATH))
            .unwrap();
        let visible = if user == USER && self.readable.load(Ordering::SeqCst) {
            *self.account.lock().unwrap()
        } else {
            None
        };
        if relative.is_empty() {
            let status = *self.list_status.lock().unwrap();
            if status != StatusCode::OK {
                return json_response(status, json!({}));
            }
            return json_response(
                StatusCode::OK,
                json!(
                    visible
                        .into_iter()
                        .map(|id| self.public_account(id))
                        .collect::<Vec<_>>()
                ),
            );
        }
        self.exact_reads.fetch_add(1, Ordering::SeqCst);
        match visible.filter(|id| relative == id.to_string()) {
            Some(id) => json_response(StatusCode::OK, self.public_account(id)),
            None => json_response(StatusCode::NOT_FOUND, json!({})),
        }
    }

    /// Собирает точный публичный ответ с положением статуса.
    fn public_account(&self, id: Uuid) -> Value {
        let mut row = row(&id.to_string(), *self.status.lock().unwrap(), false);
        row["settings"]["server_url"] = json!(CORRECT_ADDRESS);
        row["settings"]["email"] = json!(EMAIL);
        row["owner_user_uuid"] = json!(USER);
        row
    }

    /// Удерживает HTTP-ответ после получения POST, чтобы проверить повтор и уход из диалога.
    fn hold_reply(&self) -> oneshot::Sender<()> {
        let (send, receive) = oneshot::channel();
        assert!(self.reply.lock().unwrap().replace(receive).is_none());
        send
    }
}

/// Открывает панель профиля и форму через штатные действия рабочего окна.
fn open_dialog(ui: &mut VisualTestContext) {
    click(ui, OPEN);
    until(
        ui,
        "модалка подключения открылась",
        |ui| ui.debug_bounds("zulip-connect-dialog").is_some(),
    );
}

/// Выбирает первый тип и ждёт фокус поля адреса.
fn choose_zulip(ui: &mut VisualTestContext) {
    until(ui, "доступен выбор Zulip", |ui| {
        ui.debug_bounds(PROVIDER).is_some()
    });
    click(ui, PROVIDER);
    until(ui, "форма Zulip открылась", |ui| {
        ui.debug_bounds(ADDRESS).is_some()
    });
}

/// Заполняет форму синтетическими данными. Фокус на ключе остаётся для проверки Enter.
fn fill_zulip(ui: &mut VisualTestContext) {
    click(ui, ADDRESS);
    ui.simulate_input(CORRECT_ADDRESS);
    click(ui, EMAIL_FIELD);
    ui.simulate_input(EMAIL);
    click(ui, KEY_FIELD);
    ui.simulate_input(KEY);
}

/// Проверяет, показывается ли модалка живого входа, независимо от сохранённых селекторов.
fn has_modal(ui: &VisualTestContext, client: &Entity<Client>) -> bool {
    ui.read(|app| client.read(app).right_panel.read(app).has_modal())
}

/// Передаёт обе фазы Escape так же, как нативная клавиатура.
fn escape(ui: &mut VisualTestContext) {
    ui.simulate_keystrokes("escape");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("escape").unwrap(),
    });
    ui.run_until_parked();
}

/// Ждёт готовое состояние сверки со свежим локальным чтением.
fn can_check_result(ui: &VisualTestContext, client: &Entity<Client>) -> bool {
    displayed_page(ui, client)
        .is_some_and(|page| ui.read(|app| page.read(app).tested_zulip_unknown(app)))
}

/// Проверяет подтверждение импорта, один POST и переход строки с new на active по WSS.
#[gpui::test]
fn connects_zulip_once_from_profile_and_updates_status(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::scenario(StatusCode::CREATED)),
        ..Received::default()
    });
    let wire = server.state.external_accounts.as_ref().unwrap();
    let fixture = wire.connect.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _, _) = open_window(cx, profile.path(), &server, true);
    open_accounts(ui);
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    choose_zulip(ui);

    click(ui, CONSENT);
    click(ui, SUBMIT);
    until(
        ui,
        "пустые поля отмечены до POST",
        |ui| {
            ui.debug_bounds("desktop.externalAccounts.invalidZulipInput")
                .is_some()
        },
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);
    fill_zulip(ui);

    let held = fixture.hold_reply();
    press_enter(ui);
    until(ui, "Enter отправил одну команду", |_| {
        fixture.posts.load(Ordering::SeqCst) == 1
    });
    click(ui, SUBMIT);
    ui.run_until_parked();
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);
    assert!(
        has_modal(ui, &client),
        "повторное действие сохранило отправляющий диалог"
    );
    held.send(()).unwrap();
    until(
        ui,
        "201 закрыл форму после подтверждения Workspace",
        |ui| {
            !has_modal(ui, &client)
                && ui
                    .debug_bounds("profile-external-accounts-connect-accepted")
                    .is_some()
        },
    );
    until(
        ui,
        "список перечитал статус new",
        |ui| {
            clock.advance_clock(Duration::from_millis(300));
            ui.debug_bounds("desktop.externalAccounts.new").is_some()
        },
    );

    *fixture.status.lock().unwrap() = "active";
    let id = fixture.account.lock().unwrap().unwrap().to_string();
    wire.emit_account(3, &id);
    until(
        ui,
        "событие перечитало строку как active",
        |ui| {
            clock.advance_clock(Duration::from_millis(300));
            ui.debug_bounds("desktop.externalAccounts.active").is_some()
        },
    );
    assert!(page_has_rows(ui, &client, &[&id]));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Дожидается подтверждённого чтения списка до попытки нажать кнопку подключения.
fn wait_for_empty_list(ui: &mut VisualTestContext, client: &Entity<Client>) {
    until(
        ui,
        "список прочитан, можно открыть форму",
        |ui| {
            displayed_page(ui, client)
                .is_some_and(|page| ui.read(|app| page.read(app).tested_can_connect()))
                && page_has_rows(ui, client, &[])
                && ui.debug_bounds("profile-external-accounts-empty").is_some()
        },
    );
}

/// Проверяет явный отказ сервера и возврат клавиатурного фокуса к исходной кнопке.
#[gpui::test]
fn zulip_connect_forbidden_keeps_form_and_returns_focus(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::scenario(StatusCode::FORBIDDEN)),
        ..Received::default()
    });
    let fixture = server
        .state
        .external_accounts
        .as_ref()
        .unwrap()
        .connect
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _, _) = open_window(cx, profile.path(), &server, true);
    open_accounts(ui);
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    choose_zulip(ui);
    fill_zulip(ui);
    click(ui, CONSENT);
    click(ui, SUBMIT);
    until(
        ui,
        "запрет виден в открытой форме",
        |ui| {
            has_modal(ui, &client)
                && ui
                    .debug_bounds("desktop.externalAccounts.connectForbidden")
                    .is_some()
        },
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);
    escape(ui);
    until(ui, "Escape закрыл форму", |ui| {
        !has_modal(ui, &client)
    });
    press_enter(ui);
    until(
        ui,
        "Enter на возвращённом фокусе открыл форму",
        |ui| has_modal(ui, &client),
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет уход с отправленной попытки, изоляцию другого входа и сверку вместо POST.
#[gpui::test]
fn zulip_unknown_result_survives_switch_and_reconciles_from_profile(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::scenario(StatusCode::SERVICE_UNAVAILABLE)),
        ..Received::default()
    });
    let fixture = server
        .state
        .external_accounts
        .as_ref()
        .unwrap()
        .connect
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, owner, other) = open_window(cx, profile.path(), &server, true);
    open_accounts(ui);
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    choose_zulip(ui);
    fill_zulip(ui);
    click(ui, CONSENT);

    let held = fixture.hold_reply();
    click(ui, SUBMIT);
    until(ui, "запись A дошла до сервера", |_| {
        fixture.posts.load(Ordering::SeqCst) == 1
    });
    escape(ui);
    until(
        ui,
        "диалог A закрыт во время записи",
        |ui| !has_modal(ui, &client),
    );
    click_account(&client, ui, &other);
    open_accounts(ui);
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    held.send(()).unwrap();
    until(
        ui,
        "вход B может выбрать тип независимо от попытки A",
        |ui| {
            has_modal(ui, &client)
                && !can_check_result(ui, &client)
                && ui.debug_bounds(PROVIDER).is_some()
        },
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);

    escape(ui);
    click_account(&client, ui, &owner.account_id);
    open_accounts(ui);
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    until(
        ui,
        "локальная попытка A открылась для сверки",
        |ui| can_check_result(ui, &client),
    );
    until(
        ui,
        "первое точное чтение уже прошло без подтверждения",
        |_| fixture.exact_reads.load(Ordering::SeqCst) != 0,
    );
    fixture.readable.store(true, Ordering::SeqCst);
    // Первый check может застать фон той же операции. Повторяем только явное чтение.
    until(
        ui,
        "сверка подтверждает исходный POST без новой записи",
        |ui| {
            if !has_modal(ui, &client) {
                return ui
                    .debug_bounds("profile-external-accounts-connect-accepted")
                    .is_some();
            }
            if can_check_result(ui, &client) && ui.debug_bounds("zulip-connect-check").is_some() {
                click(ui, "zulip-connect-check");
            }
            false
        },
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
/// Подтверждает, что серверный запрет чтения не позволяет запустить импорт.
#[gpui::test]
fn zulip_connect_requires_confirmed_list_access(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        external_accounts: Some(Fixture::scenario(StatusCode::CREATED)),
        ..Received::default()
    });
    let fixture = server
        .state
        .external_accounts
        .as_ref()
        .unwrap()
        .connect
        .as_ref()
        .unwrap();
    *fixture.list_status.lock().unwrap() = StatusCode::FORBIDDEN;
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _, _) = open_window(cx, profile.path(), &server, true);
    open_accounts(ui);
    until(
        ui,
        "список сообщил отказ чтения",
        |ui| {
            ui.debug_bounds("desktop.externalAccounts.forbidden")
                .is_some()
        },
    );
    click(ui, OPEN);
    ui.run_until_parked();
    assert!(!has_modal(ui, &client));
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);

    *fixture.list_status.lock().unwrap() = StatusCode::OK;
    click(ui, "profile-external-accounts-retry");
    wait_for_empty_list(ui, &client);
    open_dialog(ui);
    assert!(has_modal(ui, &client));
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
