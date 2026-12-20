//! Проверяет штатный редактор, серверные черновики и отправку через локальный HTTPS.

use gpui::ClipboardItem;

use super::*;

const DRAFTS: &str = "/api/workspace/v1/mail/drafts/";
const STORAGE_FOLDER: &str = "00000000-0000-0000-0000-000000000325";
const OWN_ADDRESS: &str = "alpha@fixture.test";

/// Хранит серверные записи и число фактически принятых команд.
#[derive(Default)]
struct Records {
    drafts: std::collections::HashMap<Uuid, Value>, // Версии, полученные из POST или PUT.
    outbound: Option<Value>, // Письмо, которое сервер уже превратил в исходящее.
    creates: usize,          // Количество запросов создания.
    sends: usize,            // Количество команд.Send.
    deletes: usize,          // Количество подтверждённых удалений.
}

/// Выдаёт канонические ответы с редактируемыми черновиками и статусом SMTP.
#[derive(Default)]
pub(super) struct Fixture {
    records: Mutex<Records>, // Изменения, общие между запросами REST.
    confirm_sent: bool,      // Подтверждает обычный успех отправки вместо потерянного ответа.
}

/// Выделяет коллекцию черновиков и чтение одного подключённого ящика.
pub(super) fn handles(path: &str) -> bool {
    path.starts_with(DRAFTS) || path.starts_with(BOXES)
}

impl Fixture {
    /// Проверяет текущие ссылки, которые рабочий редактор сохранил на сервере.
    pub(super) fn draft_has_attachments(&self, refs: &[&str]) -> bool {
        self.records
            .lock()
            .unwrap()
            .drafts
            .values()
            .any(|draft| draft["attachment_urns"] == json!(refs))
    }

    /// Возвращает ссылки исходящего письма, принятого в очередь.
    pub(super) fn sent_attachments(&self) -> Option<Value> {
        self.records
            .lock()
            .unwrap()
            .outbound
            .as_ref()
            .map(|message| message["attachment_urns"].clone())
    }

    /// Связывает операции сохранения и чтения, имитируя потерю ответа после приёма отправки.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER);
        let method = request.method().clone();
        let path = request.uri().path().to_owned();
        if method == Method::GET {
            let records = self.records.lock().unwrap();
            let answer = match path.as_str() {
                BOXES => json!([mailbox()]),
                FOLDERS => json!([
                    folder(INBOX, "Inbox", "inbox"),
                    folder(STORAGE_FOLDER, "Drafts", "drafts")
                ]),
                MESSAGES => {
                    if query_value(&request, "folder_uuid") == Some(INBOX) {
                        json!([incoming()])
                    } else {
                        json!([])
                    }
                }
                DRAFTS => {
                    assert_eq!(
                        query_value(&request, "external_account_uuid"),
                        Some(MAILBOX)
                    );
                    Value::Array(records.drafts.values().cloned().collect())
                }
                path if path == format!("{BOXES}{MAILBOX}") => mailbox(),
                path if path == format!("{FOLDERS}{STORAGE_FOLDER}") => {
                    folder(STORAGE_FOLDER, "Drafts", "drafts")
                }
                path if path.starts_with(DRAFTS) => {
                    let id: Uuid = path[DRAFTS.len()..].parse().unwrap();
                    let Some(draft) = records.drafts.get(&id) else {
                        return missing();
                    };
                    draft.clone()
                }
                path if path.starts_with(MESSAGES) => {
                    let id: Uuid = path[MESSAGES.len()..].parse().unwrap();
                    if id.as_u128() == FIRST {
                        incoming()
                    } else if let Some(message) = records
                        .outbound
                        .as_ref()
                        .filter(|message| message["uuid"] == id.to_string())
                    {
                        message.clone()
                    } else {
                        return missing();
                    }
                }
                _ => panic!("неизвестное чтение почты {path}"),
            };
            return json_response(StatusCode::OK, answer);
        }
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let mut records = self.records.lock().unwrap();
        if method == Method::POST && path == DRAFTS {
            let data: Value = serde_json::from_slice(&body).unwrap();
            let id = data["uuid"].as_str().unwrap().parse().unwrap();
            assert_eq!(data["folder_uuid"], STORAGE_FOLDER);
            let draft = saved(id, data);
            assert!(records.drafts.insert(id, draft.clone()).is_none());
            records.creates += 1;
            return json_response(StatusCode::CREATED, draft);
        }
        if let Some(id) = path
            .strip_prefix(DRAFTS)
            .and_then(|path| path.strip_suffix("/actions/send/invoke"))
        {
            assert_eq!(method, Method::POST);
            assert!(body.is_empty());
            let id = id.parse().unwrap();
            let mut message = records
                .drafts
                .remove(&id)
                .expect("в очередь попадает известный черновик");
            message["draft"] = json!(false);
            message["read"] = json!(true);
            message["starred"] = json!(false);
            message["delivery_status"] = json!(if self.confirm_sent { "sent" } else { "queued" });
            records.outbound = Some(message);
            records.sends += 1;
            if self.confirm_sent {
                return json_response(StatusCode::OK, records.outbound.clone().unwrap());
            }
            return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
        }
        let id: Uuid = path
            .strip_prefix(DRAFTS)
            .expect("команда редактируемого черновика")
            .parse()
            .unwrap();
        match method {
            Method::PUT => {
                let data: Value = serde_json::from_slice(&body).unwrap();
                assert!(data.get("uuid").is_none() && data.get("folder_uuid").is_none());
                let draft = saved(id, data);
                assert!(records.drafts.insert(id, draft.clone()).is_some());
                json_response(StatusCode::OK, draft)
            }
            Method::DELETE => {
                records
                    .drafts
                    .remove(&id)
                    .expect("удаляется существующий черновик");
                records.deletes += 1;
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            }
            _ => panic!("неизвестная запись почты {path}"),
        }
    }
}

/// Возвращает активный ящик с настроенным SMTP.
fn mailbox() -> Value {
    json!({"uuid": MAILBOX, "project_id": PROJECT, "provider": "imap_smtp", "status": "active",
        "disabled": false, "capabilities": ["mail"], "settings": {"email": OWN_ADDRESS}})
}

/// Возвращает физическую папку почты для выбранного ящика.
fn folder(id: &str, name: &str, kind: &str) -> Value {
    json!({"uuid": id, "project_id": PROJECT, "external_account_uuid": MAILBOX,
        "name": name, "kind": kind, "unread_count": 0})
}

/// Формирует заголовки письма для проверки ответа и пересылки.
fn incoming() -> Value {
    let mut message = row(FIRST, INBOX);
    message["to_addresses"] = json!([OWN_ADDRESS, "person@fixture.test"]);
    message["cc_addresses"] = json!(["copy@fixture.test"]);
    message["bcc_addresses"] = json!(["private@fixture.test"]);
    message
}

/// Добавляет серверные поля к сохранённому черновику.
fn saved(id: Uuid, mut fields: Value) -> Value {
    fields["uuid"] = json!(id);
    fields["folder_uuid"] = json!(STORAGE_FOLDER);
    fields["external_account_uuid"] = json!(MAILBOX);
    fields["project_id"] = json!(PROJECT);
    fields["from_address"] = json!(OWN_ADDRESS);
    fields["draft"] = json!(true);
    fields["delivery_status"] = json!("draft");
    fields["created_at"] = json!("2026-11-25T13:00:00Z");
    fields["updated_at"] = json!("2026-11-25T13:00:00Z");
    fields
}

/// Возвращает отсутствие ресурса для сверки по UUID.
fn missing() -> Response<Full<Bytes>> {
    json_response(StatusCode::NOT_FOUND, Value::Null)
}

/// Запускает окно с рабочей почтой и тестовым фоновым профилем.
fn open_window<'a>(
    cx: &'a mut TestAppContext,
    server: &Server,
    profile: &std::path::Path,
) -> (RuntimeClient, Entity<Client>, &'a mut VisualTestContext) {
    cx.update(bind_keys);
    let (runtime, events) = start_runtime(profile, saved_account(server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "подтверждён вход", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(
        ui,
        "подтверждена папка письма",
        |ui| ui.debug_bounds(FIRST_ROW).is_some(),
    );
    (runtime, client, ui)
}

/// Читает текущий редактор, поскольку GPUI хранит старые координаты невидимых элементов.
fn compose_state(
    client: &Entity<Client>,
    ui: &VisualTestContext,
) -> Option<(bool, bool, Option<&'static str>)> {
    ui.read(|app| {
        client
            .read(app)
            .mail
            .as_ref()?
            .read(app)
            .compose_state_for_test(app)
    })
}

/// Вводит значение через тот же буфер обмена, что используется в рабочем окне.
fn paste(ui: &mut VisualTestContext, field: &'static str, text: &str) {
    click(ui, field);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(text.to_owned())));
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    ui.run_until_parked();
}

/// Проверяет панели рабочего редактора, обычный текст и одну принятую отправку.
#[gpui::test]
fn mail_compose_saves_reopens_and_sends_once(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            compose: Some(Fixture::default()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .compose
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let clock = cx.background_executor.clone();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    click(ui, "mail-compose");
    until(ui, "открыт рабочий редактор", |ui| {
        ui.debug_bounds("mail-compose-dialog").is_some()
    });
    let inserts = ui
        .debug_bounds("mail-compose-insert-row")
        .expect("панель вставок в рабочем редакторе");
    let attachment = ui
        .debug_bounds("mail-compose-add-attachment")
        .expect("скрепка в панели вставок");
    let formats = ui
        .debug_bounds("mail-compose-format-row")
        .expect("панель форматирования в рабочем редакторе");
    assert!(
        attachment.top() >= inserts.top()
            && attachment.bottom() <= inserts.bottom()
            && inserts.bottom() <= formats.top(),
        "Панель вставок {inserts:?}, скрепка {attachment:?}, форматирование {formats:?}",
    );
    paste(ui, "mail-compose-recipient-box-0", "test@fixture.test");
    press_enter(ui);
    paste(ui, "workspace-composer-editor", "**Body**");
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    // Кнопка видна по макету, но пока не меняет обычный текст письма.
    click(ui, "mail-compose-format-bold");
    click(ui, "mail-compose-expand-addresses");
    paste(ui, "mail-compose-recipient-box-1", "copy@fixture.test");
    press_enter(ui);
    paste(ui, "mail-compose-recipient-box-2", "hidden@fixture.test");
    press_enter(ui);
    paste(ui, "mail-compose-recipient-box-2", "typing");
    paste(ui, "mail-compose-subject", "Topic");
    click(ui, "mail-compose-minimize");
    until(
        ui,
        "сворачивание сохранило последнюю версию",
        |ui| {
            clock.advance_clock(Duration::from_millis(350));
            compose_state(&client, ui).is_some_and(|(minimized, _, _)| minimized)
                && fixture
                    .records
                    .lock()
                    .unwrap()
                    .drafts
                    .values()
                    .any(|draft| {
                        draft["subject"] == "Topic"
                            && draft["bcc_addresses"] == json!(["hidden@fixture.test", "typing"])
                    })
        },
    );
    {
        let records = fixture.records.lock().unwrap();
        let draft = records
            .drafts
            .values()
            .next()
            .expect("сохранённый черновик");
        assert_eq!(
            draft["payload"]["parts"],
            json!([{"kind": "text", "content": "**Body**"}]),
            "Оформление из панели не должно менять обычный текст",
        );
    }
    click(ui, "mail-compose-minimize");
    until(
        ui,
        "восстановлен тот же редактор",
        |ui| {
            compose_state(&client, ui)
                .is_some_and(|(minimized, editable, _)| !minimized && editable)
        },
    );
    click(ui, "mail-compose-send-part");
    assert_eq!(fixture.records.lock().unwrap().sends, 0);
    click(ui, "mail-compose-recipient-box-2");
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace"
    } else {
        "ctrl-a backspace"
    });
    click(ui, "mail-compose-close");
    until(
        ui,
        "черновик подтверждён и окно закрыто",
        |ui| {
            clock.advance_clock(Duration::from_millis(350));
            compose_state(&client, ui).is_none()
        },
    );
    click(ui, "mail-server-drafts");
    let id = *fixture
        .records
        .lock()
        .unwrap()
        .drafts
        .keys()
        .next()
        .unwrap();
    let selector: &'static str = format!("mail-draft-{id}").leak();
    until(
        ui,
        "сохранённая строка появилась в серверной коллекции",
        |ui| ui.debug_bounds(selector).is_some(),
    );
    click(ui, selector);
    until(
        ui,
        "сохранённый черновик открыт",
        |ui| compose_state(&client, ui) == Some((false, true, None)),
    );
    {
        let mut records = fixture.records.lock().unwrap();
        records.drafts.get_mut(&id).unwrap()["payload"]["parts"] = json!([
            {"kind": "text", "content": "Body"},
            {"kind": "html", "content": "<p><strong>Body</strong></p>"}
        ]);
    }
    click(ui, "mail-compose-send-part");
    until(
        ui,
        "изменённая на сервере версия блокирует отправку",
        |ui| compose_state(&client, ui) == Some((false, false, Some("mail.page.draftConflict"))),
    );
    assert_eq!(fixture.records.lock().unwrap().sends, 0);
    click(ui, "mail-compose-reload-draft");
    until(
        ui,
        "перечитана новая версия того же черновика",
        |ui| compose_state(&client, ui) == Some((false, true, None)),
    );
    click(ui, "mail-compose-subject");
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("Updated topic".into())));
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    click(ui, "mail-compose-send-part");
    until(
        ui,
        "после потери ответа отправка найдена по UUID",
        |ui| {
            clock.advance_clock(Duration::from_millis(350));
            ui.debug_bounds("mail-delivery-queued").is_some()
        },
    );
    {
        let mut records = fixture.records.lock().unwrap();
        assert_eq!((records.creates, records.sends), (1, 1));
        assert!(records.drafts.is_empty());
        let sent = records.outbound.as_mut().unwrap();
        assert_eq!(sent["uuid"], id.to_string());
        assert_eq!(sent["to_addresses"], json!(["test@fixture.test"]));
        assert_eq!(sent["cc_addresses"], json!(["copy@fixture.test"]));
        assert_eq!(sent["bcc_addresses"], json!(["hidden@fixture.test"]));
        assert_eq!(sent["subject"], "Updated topic");
        assert_eq!(
            sent["payload"]["parts"][1]["content"],
            "<p><strong>Body</strong></p>"
        );
        sent["delivery_status"] = json!("failed");
    }
    click(ui, "mail-compose-check-delivery");
    until(ui, "итог SMTP виден", |ui| {
        ui.debug_bounds("mail-delivery-failed").is_some()
    });
    assert_eq!(
        compose_state(&client, ui),
        Some((false, false, Some("mail.page.deliveryFailed")))
    );
    assert_eq!(fixture.records.lock().unwrap().sends, 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Показывает нижний toast только после обычного подтверждённого ответа Sent.
#[gpui::test]
fn mail_compose_shows_bottom_toast_after_confirmed_sent(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            compose: Some(Fixture {
                confirm_sent: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let clock = cx.background_executor.clone();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    click(ui, "mail-compose");
    until(ui, "открыт рабочий редактор", |ui| {
        ui.debug_bounds("mail-compose-dialog").is_some()
    });
    paste(ui, "mail-compose-recipient-box-0", "test@fixture.test");
    press_enter(ui);
    paste(ui, "workspace-composer-editor", "Body");
    click(ui, "mail-compose-send-part");
    until(
        ui,
        "подтверждены отправка и нижний toast",
        |ui| {
            clock.advance_clock(Duration::from_millis(350));
            compose_state(&client, ui)
                .is_some_and(|(_, _, status)| status == Some("mail.page.deliverySent"))
                && ui.debug_bounds("workspace-toast").is_some()
        },
    );
    let toast = ui.debug_bounds("workspace-toast").unwrap();
    assert!(
        toast.left() > px(720.) && toast.top() > px(450.),
        "Toast должен находиться в нижней правой части окна: {toast:?}",
    );
    assert_eq!(
        server
            .state
            .mail
            .as_ref()
            .unwrap()
            .compose
            .as_ref()
            .unwrap()
            .records
            .lock()
            .unwrap()
            .sends,
        1,
        "подтверждение должно соответствовать единственной реальной отправке",
    );
    drop(runtime);
}

/// Проверяет заполнение всех вариантов ответа и удаление черновика из серверной коллекции.
#[gpui::test]
fn mail_compose_replies_forward_and_deletes_saved_draft(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            compose: Some(Fixture::default()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .compose
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    click(ui, FIRST_ROW);
    until(
        ui,
        "готова карточка исходного письма",
        |ui| ui.debug_bounds("reader-reply").is_some(),
    );
    for (action, to, cc, reply, prefix) in [
        (
            "reader-reply",
            json!(["sender@fixture.test"]),
            json!([]),
            json!(Uuid::from_u128(FIRST)),
            "Re:",
        ),
        (
            "reader-reply-all",
            json!(["sender@fixture.test", "person@fixture.test"]),
            json!(["copy@fixture.test"]),
            json!(Uuid::from_u128(FIRST)),
            "Re:",
        ),
        ("reader-forward", json!([]), json!([]), Value::Null, "Fwd:"),
    ] {
        click(ui, action);
        until(
            ui,
            "ответ открыт в рабочем редакторе",
            |ui| compose_state(&client, ui) == Some((false, true, None)),
        );
        click(ui, "mail-compose-options-part");
        click(ui, "mail-compose-save");
        until(
            ui,
            "поля подтверждены сервером",
            |ui| compose_state(&client, ui) == Some((false, true, Some("mail.page.draftSaved"))),
        );
        {
            let records = fixture.records.lock().unwrap();
            let draft = records.drafts.values().next().unwrap();
            assert_eq!(draft["to_addresses"], to);
            assert_eq!(draft["cc_addresses"], cc);
            assert_eq!(draft["bcc_addresses"], json!([]));
            assert_eq!(draft["reply_to_uuid"], reply);
            assert!(draft["subject"].as_str().unwrap().starts_with(prefix));
        }
        click(ui, "mail-compose-discard");
        until(
            ui,
            "показано подтверждение удаления",
            |ui| ui.debug_bounds("mail-draft-delete-confirm").is_some(),
        );
        click(ui, "mail-draft-delete-confirm");
        until(
            ui,
            "черновик удалён, карточка снова доступна",
            |ui| {
                compose_state(&client, ui).is_none()
                    && fixture.records.lock().unwrap().drafts.is_empty()
            },
        );
    }
    assert_eq!(fixture.records.lock().unwrap().deletes, 3);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// В компактном окне кнопка возврата сохраняет подпись, а ответ всем можно сохранить.
#[gpui::test]
fn mail_compose_keeps_actions_visible_in_compact_window(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            compose: Some(Fixture::default()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    click(ui, FIRST_ROW);
    until(
        ui,
        "готово письмо для ответа всем",
        |ui| ui.debug_bounds("reader-reply-all").is_some(),
    );
    let wide_back = ui
        .debug_bounds("reader-back")
        .expect("возврат в широком окне");
    ui.simulate_resize(size(px(702.), px(631.)));
    ui.run_until_parked();
    let back = ui
        .debug_bounds("reader-back")
        .expect("возврат в компактном окне");
    click(ui, "reader-reply-all");
    until(
        ui,
        "открыт ответ всем с полями копии",
        |ui| {
            compose_state(&client, ui) == Some((false, true, None))
                && ui.debug_bounds("mail-compose-recipient-box-2").is_some()
        },
    );
    let page = ui
        .debug_bounds("workspace-section-mail")
        .expect("область почты");
    let dialog = ui.debug_bounds("mail-compose-dialog").expect("ответ всем");
    let options = ui
        .debug_bounds("mail-compose-options-part")
        .expect("меню действий с черновиком");
    assert!(
        back.size.width >= wide_back.size.width
            && dialog.left() >= page.left()
            && dialog.right() <= page.right()
            && dialog.top() >= page.top()
            && dialog.bottom() <= page.bottom()
            && options.bottom() <= dialog.bottom(),
        "Возврат {back:?} (в широком окне {wide_back:?}), область почты {page:?}, редактор {dialog:?}, меню {options:?}",
    );
    click(ui, "mail-compose-options-part");
    click(ui, "mail-compose-save");
    until(
        ui,
        "в компактном окне черновик сохранён",
        |ui| compose_state(&client, ui) == Some((false, true, Some("mail.page.draftSaved"))),
    );
    click(ui, "mail-compose-close");
    until(ui, "редактор закрыт", |ui| {
        compose_state(&client, ui).is_none()
    });
    click(ui, "reader-back");
    until(
        ui,
        "возврат открыл список писем",
        |ui| {
            ui.debug_bounds(FIRST_ROW).is_some()
                && with_page(ui, &client, LiveMail::tested_reading).is_none()
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
