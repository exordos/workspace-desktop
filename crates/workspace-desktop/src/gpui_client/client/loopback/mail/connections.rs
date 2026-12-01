//! Проверяет оба входа подключения и защиту фокуса секретного поля в рабочем окне.

use workspace_core::{
    mail::{MailChange, MailChangeKind, MailResource},
    sync::{SyncChange, SyncUpdate},
};

use super::*;

const FIRST_ADDRESS: &str = "first@fixture.test";
const SECOND_ADDRESS: &str = "second@fixture.test";
const SECOND_INBOX: &str = "00000000-0000-0000-0000-000000000327";
const DRAFTS: &str = "00000000-0000-0000-0000-000000000328";
const MANAGE_FIRST: &str = "mail-mailbox-menu-00000000-0000-0000-0000-000000000321";
const FIXTURE_PASSWORD: &str = "mail-test-password";
const REPLACEMENT_PASSWORD: &str = "new-mail-test-password";

/// Держит собственный снимок ящиков и числа ожидаемых команд.
#[derive(Default)]
pub(super) struct Fixture {
    state: Mutex<Records>, // Снимок для REST и управляемой готовности IMAP/SMTP.
}

/// Хранит только публичные настройки и итог проверки запроса пароля.
#[derive(Default)]
struct Records {
    mailboxes: Vec<Value>,   // Ящики в порядке подключения.
    folders: Vec<Value>,     // Импортированные и созданные клиентом папки.
    replaced_password: bool, // Пароль пришёл из маскированного поля в ожидаемый PUT.
}

impl Fixture {
    /// Начинает тест с подключением, которое ещё ожидает первой синхронизации.
    fn with_checking_mailbox() -> Self {
        Self {
            state: Mutex::new(Records {
                mailboxes: vec![mailbox(MAILBOX, json!({"email": FIRST_ADDRESS}), "new")],
                ..Records::default()
            }),
        }
    }

    /// Возвращает назначенный Desktop UUID, как только команда записана.
    fn mailbox_id(&self, index: usize) -> Option<Uuid> {
        let records = self.state.lock().unwrap();
        records.mailboxes.get(index)?["uuid"].as_str()?.parse().ok()
    }

    /// Имитирует проверку провайдера и импорт входящих без папки черновиков.
    fn activate(&self, id: Uuid, inbox: &str) {
        let mut records = self.state.lock().unwrap();
        records
            .mailboxes
            .iter_mut()
            .find(|row| row["uuid"] == id.to_string())
            .unwrap()["status"] = json!("active");
        records.folders.push(folder(inbox, id, "inbox", "Inbox"));
    }

    /// Возвращает результаты штатных запросов почты без отправки во внешнюю сеть.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER);
        let method = request.method().clone();
        let path = request.uri().path().to_owned();
        let query_folder = query_value(&request, "folder_uuid").map(str::to_owned);
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let mut records = self.state.lock().unwrap();
        match (method, path.as_str()) {
            (Method::GET, BOXES) => json_response(StatusCode::OK, json!(records.mailboxes)),
            (Method::GET, FOLDERS) => json_response(StatusCode::OK, json!(records.folders)),
            (Method::GET, MESSAGES) => {
                if query_folder.as_deref() == Some(INBOX) {
                    json_response(StatusCode::OK, json!([first_message(&records)]))
                } else {
                    json_response(StatusCode::OK, json!([]))
                }
            }
            (Method::GET, path) if path.starts_with(BOXES) => records
                .mailboxes
                .iter()
                .find(|row| row["uuid"].as_str() == Some(&path[BOXES.len()..]))
                .map_or_else(
                    || json_response(StatusCode::NOT_FOUND, Value::Null),
                    |row| json_response(StatusCode::OK, row.clone()),
                ),
            (Method::GET, path) if path.starts_with(MESSAGES) => {
                json_response(StatusCode::OK, first_message(&records))
            }
            (Method::POST, BOXES) => {
                let mut posted: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(posted["provider"], "imap_smtp");
                let id = posted["uuid"].as_str().unwrap().to_owned();
                let mut settings = posted["settings"].take();
                let password = settings
                    .as_object_mut()
                    .unwrap()
                    .remove("password")
                    .unwrap();
                assert!(
                    password.as_str() == Some(FIXTURE_PASSWORD),
                    "Ожидается пароль тестового подключения"
                );
                let row = mailbox(&id, settings, "new");
                records.mailboxes.push(row.clone());
                json_response(StatusCode::CREATED, row)
            }
            (Method::POST, FOLDERS) => {
                let posted: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(posted["kind"], "drafts");
                assert_eq!(posted["name"], "Drafts (Workspace)");
                let id = posted["external_account_uuid"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                let row = folder(DRAFTS, id, "drafts", "Drafts (Workspace)");
                assert!(
                    !records
                        .folders
                        .iter()
                        .any(|folder| folder["kind"] == "drafts")
                );
                records.folders.push(row.clone());
                json_response(StatusCode::CREATED, row)
            }
            (Method::PUT, path) if path == format!("{BOXES}{MAILBOX}") => {
                let posted: Value = serde_json::from_slice(&body).unwrap();
                records.replaced_password =
                    posted["settings"]["password"].as_str() == Some(REPLACEMENT_PASSWORD);
                records.mailboxes[0]["status"] = json!("new");
                json_response(StatusCode::OK, records.mailboxes[0].clone())
            }
            _ => panic!("Неизвестный запрос почты {path}"),
        }
    }
}

/// Возвращает безопасный ответ внешнего почтового подключения.
fn mailbox(id: &str, settings: Value, status: &str) -> Value {
    json!({"uuid": id, "project_id": PROJECT, "provider": "imap_smtp", "capabilities": ["mail"],
        "disabled": false, "status": status, "settings": settings})
}

/// Возвращает физическую папку именно указанного подключения.
fn folder(id: &str, mailbox: Uuid, kind: &str, name: &str) -> Value {
    json!({"uuid": id, "project_id": PROJECT, "external_account_uuid": mailbox,
        "kind": kind, "name": name, "unread_count": 0})
}

/// Привязывает исходное письмо к UUID первого подключения из тестовой формы.
fn first_message(records: &Records) -> Value {
    let mut row = row(FIRST, INBOX);
    row["external_account_uuid"] = records.mailboxes[0]["uuid"].clone();
    row
}

/// Открывает настоящую страницу после восстановления тестового аккаунта.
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
    (runtime, client, ui)
}

/// Заполняет обычные и маскированные поля общим способом из окна.
fn submit(ui: &mut VisualTestContext, address: &str) {
    until(ui, "видны поля подключения", |ui| {
        ui.debug_bounds("mail-mailbox-email").is_some()
    });
    for (selector, text) in [
        ("mail-mailbox-email", address),
        ("mail-mailbox-password", FIXTURE_PASSWORD),
        ("mail-mailbox-imap-host", "imap.fixture.test"),
        ("mail-mailbox-smtp-host", "smtp.fixture.test"),
    ] {
        click(ui, selector);
        ui.simulate_input(text);
        ui.run_until_parked();
    }
    click(ui, "mail-mailbox-form-submit");
}

/// Подаёт обновление того же поколения, которое обычно приходит из журнала Workspace.
fn notify_ready(ui: &mut VisualTestContext, client: &Entity<Client>, id: Uuid) {
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            let session = client.shell.selected().unwrap().clone();
            client.handle_runtime(
                RuntimeEvent::Sync(SyncUpdate {
                    context: session.owner,
                    generation: session.generation,
                    change: SyncChange::MailChanged(MailChange {
                        resource: MailResource::Mailbox,
                        id,
                        kind: MailChangeKind::Updated,
                        folder_id: None,
                        mailbox_id: Some(id),
                    }),
                }),
                cx,
            );
        })
    });
}

/// Читает состояние текущего редактора вместо устаревших координат закрытого диалога.
fn editor_visible(ui: &VisualTestContext, client: &Entity<Client>) -> bool {
    ui.read(|app| {
        client
            .read(app)
            .mail
            .as_ref()
            .unwrap()
            .read(app)
            .compose_state_for_test(app)
            .is_some()
    })
}

/// Из «Написать» доходит до нового письма, а второй ящик оставляет читатель открытым.
#[gpui::test]
fn connects_mailbox_for_compose_and_adds_another_below_groups(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            connections: Some(Fixture::default()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .connections
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let clock = cx.background_executor.clone();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    until(
        ui,
        "пустая почта предлагает подключить первый ящик",
        |ui| ui.debug_bounds("mail-connect-mailbox-empty").is_some(),
    );
    assert!(ui.debug_bounds("mail-connect-mailbox-add").is_none());
    click(ui, "mail-compose");
    submit(ui, FIRST_ADDRESS);
    until(
        ui,
        "первый ящик принят и проверяется",
        |ui| ui.debug_bounds("mail-sender-check").is_some(),
    );
    assert!(!editor_visible(ui, &client));
    let first = fixture.mailbox_id(0).expect("одна подтверждённая запись");
    fixture.activate(first, INBOX);
    notify_ready(ui, &client, first);
    until(
        ui,
        "черновики подготовлены и открыт редактор",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            editor_visible(ui, &client)
        },
    );
    assert!(
        fixture
            .state
            .lock()
            .unwrap()
            .folders
            .iter()
            .any(|folder| folder["kind"] == "drafts")
    );
    click(ui, "mail-compose-close");
    until(ui, "видно первое входящее", |ui| {
        !editor_visible(ui, &client) && ui.debug_bounds(FIRST_ROW).is_some()
    });
    click(ui, FIRST_ROW);
    until(ui, "первое письмо открыто", |ui| {
        with_page(ui, &client, LiveMail::tested_reading) == Some((Uuid::from_u128(FIRST), true))
    });
    let another = ui
        .debug_bounds("mail-connect-mailbox-add")
        .expect("действие после групп");
    let last_folder_action = ui
        .debug_bounds("mail-add-folder-workspace")
        .expect("действие последней группы");
    assert!(another.top() >= last_folder_action.bottom());
    click(ui, "mail-connect-mailbox-add");
    submit(ui, SECOND_ADDRESS);
    until(ui, "принят второй ящик", |_| {
        fixture.mailbox_id(1).is_some()
    });
    let second = fixture.mailbox_id(1).unwrap();
    fixture.activate(second, SECOND_INBOX);
    notify_ready(ui, &client, second);
    until(
        ui,
        "второй ящик виден как активный",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, |page| page.tested_ready_mailbox(second))
        },
    );
    assert_eq!(
        with_page(ui, &client, LiveMail::tested_reading),
        Some((Uuid::from_u128(FIRST), true))
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Готовность ящика во время смены пароля не переводит фокус в редактор письма.
#[gpui::test]
fn mailbox_readiness_cannot_steal_password_focus_from_management(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            connections: Some(Fixture::with_checking_mailbox()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .connections
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let clock = cx.background_executor.clone();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    until(ui, "доступно меню ящика", |ui| {
        ui.debug_bounds(MANAGE_FIRST).is_some()
    });
    click(ui, "mail-compose");
    until(ui, "письмо ждёт подключение", |ui| {
        ui.debug_bounds("mail-sender-check").is_some()
    });
    click(ui, MANAGE_FIRST);
    click(ui, "mail-mailbox-password-action");
    click(ui, "mail-mailbox-password");
    let id = MAILBOX.parse().unwrap();
    fixture.activate(id, INBOX);
    notify_ready(ui, &client, id);
    until(
        ui,
        "окно получило Active с открытым диалогом пароля",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, |page| page.tested_ready_mailbox(id))
        },
    );
    assert!(!editor_visible(ui, &client));
    ui.simulate_input(REPLACEMENT_PASSWORD);
    ui.run_until_parked();
    click(ui, "mail-mailbox-form-submit");
    until(
        ui,
        "поле передало пароль только в API подключения",
        |_| fixture.state.lock().unwrap().replaced_password,
    );
    assert!(!editor_visible(ui, &client));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
