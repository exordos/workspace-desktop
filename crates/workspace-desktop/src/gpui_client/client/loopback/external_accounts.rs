//! Проверяет обновление и отвязку подключения Zulip из профиля через локальный HTTPS.

use super::*;

mod unlink;

const COLLECTION: &str = "/api/workspace/v1/messenger/external_accounts/";
const ZULIP_A: &str = "10000000-0000-4000-8000-000000000101";
const ZULIP_B: &str = "10000000-0000-4000-8000-000000000102";
const EDIT_A: &str = "profile-zulip-edit-10000000-0000-4000-8000-000000000101";
const EDIT_B: &str = "profile-zulip-edit-10000000-0000-4000-8000-000000000102";
const SAVE: &str = "profile-zulip-save";
const CANCEL: &str = "profile-zulip-cancel";
const KEY: &str = "profile-zulip-api-key";
const URL: &str = "https://updated.fixture.test";
const EMAIL: &str = "zulip@fixture.test";
const TEST_KEY: &str = "synthetic-zulip-test-key";
const CLIPBOARD: &str = "контрольный текст буфера";

/// Отдаёт разные подключения A и B и меняет публичный статус после подтверждённого PUT.
pub(super) struct Fixture {
    release: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает первый PUT для второго клика.
    updates: AtomicUsize,   // Число запросов PUT по исходному UUID владельца.
    updated: AtomicBool,    // Первый PUT обновил публичные сведения.
    refreshed: AtomicUsize, // Чтения публичного статуса после изменения.
    unlink: Option<unlink::Fixture>, // Ответы сервера в сценарии отвязки.
}

/// Выбирает коллекцию и адресные операции с подключением Zulip.
pub(super) fn handles(path: &str) -> bool {
    path.starts_with(COLLECTION)
}

impl Fixture {
    /// Возвращает безопасный снимок или управляемый ответ на запись.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        let id = if owner == USER { ZULIP_A } else { ZULIP_B };
        let path = request.uri().path();
        if path == COLLECTION {
            assert_eq!(request.method(), Method::GET);
            assert_eq!(query_value(&request, "provider"), Some("zulip"));
            if let Some(unlink) = &self.unlink {
                return unlink.read(owner, self.row(id, owner));
            }
            self.observe_read(owner);
            if owner == USER && self.updates.load(Ordering::SeqCst) >= 4 {
                return json_response(StatusCode::OK, json!([]));
            }
            return json_response(StatusCode::OK, json!([self.row(id, owner)]));
        }
        assert_eq!(
            path.strip_prefix(COLLECTION),
            Some(id),
            "адресный запрос должен использовать UUID существующей связи владельца",
        );
        if request.method() == Method::DELETE {
            return self.unlink.as_ref().unwrap().delete(request, owner).await;
        }
        if request.method() == Method::GET {
            self.observe_read(owner);
            return json_response(StatusCode::OK, self.row(id, owner));
        }
        assert_eq!(request.method(), Method::PUT);
        assert_eq!(owner, USER, "форма A может отправить данные только от A");
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body == json!({"settings":{"server_url":URL,"email":EMAIL,"api_key":TEST_KEY}}),
            "PUT должен содержать полный набор настроек Zulip",
        );
        match self.updates.fetch_add(1, Ordering::SeqCst) {
            0 => {
                let release = self.release.lock().unwrap().take().unwrap();
                release.await.unwrap();
                let receipt = self.row(id, owner);
                self.updated.store(true, Ordering::SeqCst);
                json_response(StatusCode::OK, receipt)
            }
            1 => json_response(StatusCode::FORBIDDEN, Value::Null),
            2 => json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null),
            3 => json_response(StatusCode::NOT_FOUND, Value::Null),
            _ => panic!("повторный или неожиданный PUT"),
        }
    }

    /// Возвращает публичные поля текущего соединения без ключа.
    fn row(&self, id: &str, owner: &str) -> Value {
        let updated = owner == USER && self.updated.load(Ordering::SeqCst);
        json!({
            "uuid": id,
            "provider": "zulip",
            "status": if updated { "syncing" } else { "active" },
            "project_id": PROJECT,
            "owner_user_uuid": owner,
            "disabled": false,
            "settings": {
                "server_url": if updated { URL } else { "https://old.fixture.test" },
                "email": EMAIL,
            },
        })
    }

    /// Считает отдельные чтения обновлённого публичного статуса.
    fn observe_read(&self, owner: &str) {
        if owner == USER && self.updated.load(Ordering::SeqCst) {
            self.refreshed.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Открывает форму из строки внешнего подключения текущего профиля.
fn open_editor(ui: &mut VisualTestContext, client: &Entity<Client>, edit: &'static str) {
    until(
        ui,
        "доступна правка существующей связи",
        |ui| {
            page_state(ui, client).is_some_and(|(_, empty)| !empty)
                && ui.debug_bounds(edit).is_some()
        },
    );
    click(ui, edit);
    until(
        ui,
        "доступен ввод нового ключа",
        |ui| has_modal(ui, client) && ui.debug_bounds(KEY).is_some(),
    );
}

/// Вводит полный синтетический набор данных с клавиатуры.
fn fill_credentials(ui: &mut VisualTestContext, with_key: bool) {
    for (selector, value) in [
        ("profile-zulip-server-url", URL),
        ("profile-zulip-email", EMAIL),
    ] {
        click(ui, selector);
        ui.simulate_keystrokes("secondary-a");
        ui.simulate_input(value);
    }
    if with_key {
        click(ui, KEY);
        ui.simulate_input(TEST_KEY);
    }
}

/// Проверяет, что после закрытия или смены входа прежний ключ не позволяет отправить форму.
fn expect_new_key(
    ui: &mut VisualTestContext,
    client: &Entity<Client>,
    fixture: &Fixture,
    step: &str,
) {
    let attempts = fixture.updates.load(Ordering::SeqCst);
    fill_credentials(ui, false);
    ui.update(|window, app| window.draw(app).clear());
    click(ui, SAVE);
    assert!(
        has_modal(ui, client),
        "{step}: недоступная кнопка не закрывает форму"
    );
    click(ui, KEY);
    press_enter(ui);
    assert!(
        has_modal(ui, client),
        "{step}: Enter в пустом поле не закрывает форму"
    );
    assert_eq!(
        fixture.updates.load(Ordering::SeqCst),
        attempts,
        "{step}: сервер не должен получить PUT без нового ключа",
    );
}

/// Проверяет живой модальный слой вместо координат прошлых кадров GPUI.
fn has_modal(ui: &mut VisualTestContext, client: &Entity<Client>) -> bool {
    ui.read(|app| client.read(app).right_panel.read(app).has_modal())
}

/// Читает текущее уведомление и состояние списка из видимой страницы Zulip.
fn page_state(
    ui: &mut VisualTestContext,
    client: &Entity<Client>,
) -> Option<(Option<&'static str>, bool)> {
    ui.read(|app| profile::tested_zulip_page(client.read(app).right_panel.read(app), app))
}

/// Готовит сервер с удержанием первого PUT для проверки параллельной отправки.
fn held_update_server() -> (Server, oneshot::Sender<()>) {
    let (release, wait) = oneshot::channel();
    let server = Server::serve(Received {
        external_accounts: Some(Fixture {
            release: Mutex::new(Some(wait)),
            updates: AtomicUsize::new(0),
            updated: AtomicBool::new(false),
            refreshed: AtomicUsize::new(0),
            unlink: None,
        }),
        ..Received::default()
    });
    (server, release)
}

/// Восстанавливает оба синтетических входа и открывает рабочее окно на A.
fn open_workspace<'a>(
    cx: &'a mut TestAppContext,
    server: &Server,
    profile: &std::path::Path,
) -> (
    RuntimeClient,
    Entity<Client>,
    &'a mut VisualTestContext,
    AccountId,
    AccountId,
) {
    cx.update(bind_keys);
    let a = saved_account(server, USER, Uuid::nil());
    let owner_a = a.context.account_id.clone();
    let b = saved_account(server, PEER, PEER.parse().unwrap());
    let owner_b = b.context.account_id.clone();
    JsonAccountStore::open(profile).unwrap().save(&b).unwrap();
    let (runtime, events) = start_runtime(profile, a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(owner_a.clone()),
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
        "оба входа доступны в рабочем окне",
        |ui| {
            server.state.ready.load(Ordering::SeqCst) >= 2
                && ui.debug_bounds("workspace-profile-trigger").is_some()
        },
    );
    (runtime, client, ui, owner_a, owner_b)
}

/// Открывает текущую страницу подключений обычным маршрутом профиля.
fn open_connections(ui: &mut VisualTestContext) {
    click(ui, "workspace-profile-trigger");
    click(ui, "profile-external-accounts");
}

/// Передаёт штатное действие смены входа, когда модальный слой перехватил мышь.
fn switch_with_open_editor(ui: &mut VisualTestContext, client: &Entity<Client>, owner: &AccountId) {
    // Модальный слой перехватывает мышь. Доставляем событие смены входа через Shell.
    ui.update(|_, app| {
        client.update(app, |view, cx| {
            let session = view
                .shell
                .accounts()
                .iter()
                .find(|row| row.session.owner.account_id == *owner)
                .unwrap()
                .session
                .clone();
            view.handle_action(ShellAction::SelectAccount(session), cx);
        });
    });
    until(
        ui,
        "смена входа закрыла форму A",
        |ui| !has_modal(ui, client),
    );
}

/// Проводит обычный профиль через сохранение, сверку статуса и ошибки.
#[gpui::test]
fn profile_updates_existing_zulip_and_clears_credentials(cx: &mut TestAppContext) {
    let (server, release) = held_update_server();
    let fixture = server.state.external_accounts.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui, owner_a, owner_b) = open_workspace(cx, &server, profile.path());
    open_connections(ui);
    open_editor(ui, &client, EDIT_A);
    expect_new_key(ui, &client, fixture, "первое открытие");
    fill_credentials(ui, true);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(CLIPBOARD.into())));
    ui.simulate_keystrokes("secondary-a secondary-c");
    assert!(
        ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()))
            .as_deref()
            == Some(CLIPBOARD),
        "маскированное поле не должно копировать ключ",
    );
    click(ui, CANCEL);
    open_editor(ui, &client, EDIT_A);
    expect_new_key(ui, &client, fixture, "открытие после отмены");
    fill_credentials(ui, true);
    click(ui, SAVE);
    until(
        ui,
        "сервер удерживает первый PUT",
        |ui| {
            fixture.updates.load(Ordering::SeqCst) == 1
                && ui.debug_bounds("profile-zulip-saving").is_some()
        },
    );
    click(ui, SAVE);
    release.send(()).unwrap();
    until(
        ui,
        "сохранение и новое чтение статуса подтверждены",
        |ui| {
            page_state(ui, &client) == Some((Some("profile-zulip-saved"), false))
                && ui.debug_bounds("profile-zulip-status-syncing").is_some()
                && fixture.refreshed.load(Ordering::SeqCst) > 0
        },
    );
    assert_eq!(fixture.updates.load(Ordering::SeqCst), 1);

    open_editor(ui, &client, EDIT_A);
    expect_new_key(ui, &client, fixture, "открытие после успешного сохранения");
    fill_credentials(ui, true);
    switch_with_open_editor(ui, &client, &owner_b);
    open_connections(ui);
    open_editor(ui, &client, EDIT_B);
    expect_new_key(ui, &client, fixture, "открытие для другого владельца");
    click(ui, CANCEL);
    click_account(&client, ui, &owner_a);
    open_connections(ui);

    for (count, result) in [
        (2, "profile-zulip-forbidden"),
        (3, "profile-zulip-outcome-unknown"),
        (4, "profile-zulip-not-found"),
    ] {
        open_editor(ui, &client, EDIT_A);
        let prior_reads = fixture.refreshed.load(Ordering::SeqCst);
        fill_credentials(ui, true);
        click(ui, SAVE);
        until(
            ui,
            "ошибка показана без подтверждения сохранения",
            |ui| {
                if count == 2 {
                    has_modal(ui, &client) && ui.debug_bounds(result).is_some()
                } else {
                    !has_modal(ui, &client)
                        && page_state(ui, &client).is_some_and(|(notice, _)| notice == Some(result))
                }
            },
        );
        assert_ne!(
            page_state(ui, &client).and_then(|(notice, _)| notice),
            Some("profile-zulip-saved")
        );
        assert_eq!(fixture.updates.load(Ordering::SeqCst), count);
        if has_modal(ui, &client) {
            click(ui, CANCEL);
        }
        if count >= 3 {
            until(
                ui,
                "после ошибки перечитан статус",
                |_| fixture.refreshed.load(Ordering::SeqCst) > prior_reads,
            );
        }
    }
    until(
        ui,
        "после 404 список больше не предлагает правку исчезнувшей связи",
        |ui| page_state(ui, &client) == Some((Some("profile-zulip-not-found"), true)),
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Удерживает PUT при смене входа и проверяет повторную отправку из нового окна профиля A.
#[gpui::test]
fn profile_does_not_repeat_zulip_update_after_switching_accounts(cx: &mut TestAppContext) {
    let (server, release) = held_update_server();
    let fixture = server.state.external_accounts.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui, owner_a, owner_b) = open_workspace(cx, &server, profile.path());
    open_connections(ui);
    open_editor(ui, &client, EDIT_A);
    fill_credentials(ui, true);
    click(ui, SAVE);
    until(
        ui,
        "сервер удерживает PUT исходной формы A",
        |_| fixture.updates.load(Ordering::SeqCst) == 1,
    );

    switch_with_open_editor(ui, &client, &owner_b);
    click_account(&client, ui, &owner_a);
    open_connections(ui);
    open_editor(ui, &client, EDIT_A);
    fill_credentials(ui, true);
    click(ui, SAVE);
    until(
        ui,
        "в новой форме видна уже выполняемая запись",
        |ui| ui.debug_bounds("profile-zulip-already-updating").is_some(),
    );
    assert_eq!(
        fixture.updates.load(Ordering::SeqCst),
        1,
        "другая форма не может повторить старый PUT по тому же UUID",
    );

    release.send(()).unwrap();
    until(
        ui,
        "первый PUT завершил сверку статуса",
        |_| fixture.refreshed.load(Ordering::SeqCst) == 1,
    );
    assert_eq!(fixture.updates.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
