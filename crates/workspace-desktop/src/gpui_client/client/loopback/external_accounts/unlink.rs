//! Проверяет отвязку Zulip из профиля на локальных подключениях двух владельцев.

use super::*;

const UNLINK_A: &str = "profile-zulip-unlink-10000000-0000-4000-8000-000000000101";
const UNLINK_B: &str = "profile-zulip-unlink-10000000-0000-4000-8000-000000000102";
const SUBMIT: &str = "profile-zulip-unlink-submit";
const CANCEL: &str = "profile-zulip-unlink-cancel";
const FORBIDDEN: &str = "profile-zulip-unlink-forbidden";
const UNKNOWN: &str = "profile-zulip-unlink-unknown";
const STILL_LINKED: &str = "profile-zulip-unlink-still-linked";

/// Управляет отказом, неопределённым ответом и подтверждением DELETE.
pub(super) struct Fixture {
    direct_success: bool,  // Первый DELETE может сразу ждать подтверждения.
    deletes: AtomicUsize,  // Считает запросы удаления для A.
    fail_read: AtomicBool, // Срывает ближайшее чтение текущего владельца.
    release: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает последний DELETE.
    removed: AtomicBool,   // Подключение A отвязано на сервере.
    refreshed: AtomicUsize, // Чтения списка после подтверждённой отвязки.
}

/// Готовит локальные данные без изменения настоящей связи с Zulip.
fn server(direct_success: bool) -> (Server, oneshot::Sender<()>) {
    let (release, wait) = oneshot::channel();
    let server = Server::serve(Received {
        external_accounts: Some(super::Fixture {
            release: Mutex::new(None),
            updates: AtomicUsize::new(0),
            updated: AtomicBool::new(false),
            refreshed: AtomicUsize::new(0),
            unlink: Some(Fixture {
                direct_success,
                deletes: AtomicUsize::new(0),
                fail_read: AtomicBool::new(false),
                release: Mutex::new(Some(wait)),
                removed: AtomicBool::new(false),
                refreshed: AtomicUsize::new(0),
            }),
        }),
        ..Received::default()
    });
    (server, release)
}

impl Fixture {
    /// Возвращает список владельца, когда его разрешено прочитать.
    pub(super) fn read(&self, owner: &str, account: Value) -> Response<Full<Bytes>> {
        if owner == USER {
            if self.fail_read.swap(false, Ordering::SeqCst) {
                return json_response(StatusCode::FORBIDDEN, Value::Null);
            }
            if self.removed.load(Ordering::SeqCst) {
                self.refreshed.fetch_add(1, Ordering::SeqCst);
                return json_response(StatusCode::OK, json!([]));
            }
        }
        json_response(StatusCode::OK, json!([account]))
    }

    /// Проверяет владельца и отсутствие тела, затем отдаёт запланированный ответ.
    pub(super) async fn delete(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER, "отвязка A должна использовать сессию A");
        let body = request.into_body().collect().await.unwrap().to_bytes();
        assert!(body.is_empty(), "DELETE не должен содержать тело");
        match (
            self.direct_success,
            self.deletes.fetch_add(1, Ordering::SeqCst),
        ) {
            (false, 0) => json_response(StatusCode::FORBIDDEN, Value::Null),
            (false, 1) => {
                self.fail_read.store(true, Ordering::SeqCst);
                json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null)
            }
            (false, 2) | (true, 0) => {
                let release = self.release.lock().unwrap().take().unwrap();
                release.await.unwrap();
                self.removed.store(true, Ordering::SeqCst);
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            }
            _ => panic!("повторный или неожиданный DELETE"),
        }
    }
}

/// Читает состояние текущего диалога, поскольку GPUI хранит координаты прошлых кадров.
fn dialog_state(
    ui: &mut VisualTestContext,
    client: &Entity<Client>,
) -> Option<(bool, Option<&'static str>)> {
    ui.read(|app| profile::tested_zulip_unlink(client.read(app).right_panel.read(app), app))
}

/// Открывает диалог из списка и дожидается доступности действия.
fn open_unlink(ui: &mut VisualTestContext, client: &Entity<Client>, selector: &'static str) {
    until(
        ui,
        "доступна кнопка отвязки существующей связи",
        |ui| {
            page_state(ui, client).is_some_and(|(_, empty)| !empty)
                && ui.debug_bounds(selector).is_some()
        },
    );
    click(ui, selector);
    until(
        ui,
        &format!("открылся диалог отвязки {selector}"),
        |ui| dialog_state(ui, client).is_some(),
    );
    until(
        ui,
        &format!("готово действие в диалоге {selector}"),
        |ui| {
            dialog_state(ui, client).is_some_and(|(ready, _)| ready)
                && ui.debug_bounds(SUBMIT).is_some()
        },
    );
}

/// Проверяет, что клавиатурный фокус вернулся в заголовок открытого списка.
fn is_panel_close_focused(ui: &mut VisualTestContext, client: &Entity<Client>) -> bool {
    ui.update(|window, app| {
        client
            .read(app)
            .right_panel
            .read(app)
            .keyboard_area()
            .is_some_and(|(_, close)| window.focused(app) == Some(close))
    })
}

/// Проходит отмену, отказ, потерю ответа, сверку после смены профиля и подтверждение.
#[gpui::test]
fn profile_unlinks_existing_zulip_after_confirmation_and_reconciliation(cx: &mut TestAppContext) {
    let (server, release) = server(false);
    let fixture = server
        .state
        .external_accounts
        .as_ref()
        .unwrap()
        .unlink
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui, owner_a, owner_b) = open_workspace(cx, &server, profile.path());
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_A);
    click(ui, CANCEL);
    assert!(!has_modal(ui, &client));
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 0);

    open_unlink(ui, &client, UNLINK_A);
    click(ui, SUBMIT);
    until(
        ui,
        "403 оставил диалог открытым для повторной попытки",
        |ui| dialog_state(ui, &client) == Some((true, Some(FORBIDDEN))),
    );
    assert_eq!(page_state(ui, &client), Some((None, false)));

    click(ui, SUBMIT);
    until(
        ui,
        "после 503 и отказа GET нужна сверка",
        |ui| dialog_state(ui, &client) == Some((true, Some(UNKNOWN))),
    );
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 2);

    switch_with_open_editor(ui, &client, &owner_b);
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_B);
    assert!(
        dialog_state(ui, &client) == Some((true, None)),
        "результат A не относится к B"
    );
    click(ui, CANCEL);
    click_account(&client, ui, &owner_a);
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_A);
    assert!(
        dialog_state(ui, &client) == Some((true, Some(UNKNOWN))),
        "новый диалог A должен помнить сверку"
    );

    fixture.fail_read.store(true, Ordering::SeqCst);
    click(ui, SUBMIT);
    until(
        ui,
        "повторный сбой чтения оставил сверку доступной",
        |ui| {
            !fixture.fail_read.load(Ordering::SeqCst)
                && dialog_state(ui, &client) == Some((true, Some(UNKNOWN)))
        },
    );
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 2);

    click(ui, SUBMIT);
    until(
        ui,
        "чтение подтвердило, что запись всё ещё есть",
        |ui| dialog_state(ui, &client) == Some((true, Some(STILL_LINKED))),
    );
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 2);

    click(ui, SUBMIT);
    until(
        ui,
        "сервер удерживает DELETE после явного повтора",
        |ui| {
            fixture.deletes.load(Ordering::SeqCst) == 3
                && dialog_state(ui, &client) == Some((false, None))
        },
    );
    click(ui, SUBMIT);
    release.send(()).unwrap();
    until(
        ui,
        "204 закрыл диалог и обновил список",
        |ui| {
            !has_modal(ui, &client)
                && page_state(ui, &client) == Some((Some("profile-zulip-unlinked"), true))
                && fixture.refreshed.load(Ordering::SeqCst) > 0
        },
    );
    assert!(is_panel_close_focused(ui, &client));
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 3);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Применяет поздний 204 к новой странице A, сохраняя диалог, открытый после переключения.
#[gpui::test]
fn profile_refreshes_reopened_zulip_list_after_late_unlink(cx: &mut TestAppContext) {
    let (server, release) = server(true);
    let fixture = server
        .state
        .external_accounts
        .as_ref()
        .unwrap()
        .unlink
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui, owner_a, owner_b) = open_workspace(cx, &server, profile.path());
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_A);
    click(ui, SUBMIT);
    until(
        ui,
        "сервер удерживает DELETE профиля A",
        |_| fixture.deletes.load(Ordering::SeqCst) == 1,
    );

    switch_with_open_editor(ui, &client, &owner_b);
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_B);
    assert_eq!(page_state(ui, &client), Some((None, false)));
    assert!(dialog_state(ui, &client) == Some((true, None)));
    click(ui, CANCEL);

    click_account(&client, ui, &owner_a);
    open_connections(ui);
    open_unlink(ui, &client, UNLINK_A);
    assert_eq!(page_state(ui, &client), Some((None, false)));
    assert!(dialog_state(ui, &client) == Some((true, Some(UNKNOWN))));
    release.send(()).unwrap();
    until(
        ui,
        "поздний 204 обновил открытый заново список A",
        |ui| {
            page_state(ui, &client) == Some((Some("profile-zulip-unlinked"), true))
                && fixture.refreshed.load(Ordering::SeqCst) > 0
        },
    );
    assert!(
        has_modal(ui, &client),
        "старый ответ не закрывает новый диалог"
    );
    click(ui, CANCEL);
    assert!(is_panel_close_focused(ui, &client));
    assert_eq!(fixture.deletes.load(Ordering::SeqCst), 1);

    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
