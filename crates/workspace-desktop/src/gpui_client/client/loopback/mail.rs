//! Проверяет работу почты из верхней панели через штатные GPUI, RuntimeClient и HTTPS.
//! Синтетический сервер различает запросы двух аккаунтов и может задержать одну страницу.

mod attachments;
mod background;
mod compose;
mod warm_restore;
mod write;

use gpui::{ScrollDelta, ScrollWheelEvent, point};
use workspace_core::{
    mail::{MailChange, MailChangeKind, MailResource},
    sync::{SyncChange, SyncUpdate},
};

use super::*;

const BOXES: &str = "/api/workspace/v1/external_accounts/";
const FOLDERS: &str = "/api/workspace/v1/mail/folders/";
const MESSAGES: &str = "/api/workspace/v1/mail/messages/";
const DRAFTS: &str = "/api/workspace/v1/mail/drafts/";
const MAILBOX: &str = "00000000-0000-0000-0000-000000000321";
const ARCHIVE: &str = "00000000-0000-0000-0000-000000000322";
const INBOX: &str = "00000000-0000-0000-0000-000000000323";
const WORKSPACE: &str = "00000000-0000-0000-0000-000000000324";
const FIRST: u128 = 900;
const LAST: u128 = FIRST + 29;
const NEXT: u128 = LAST + 1;
const FIRST_ROW: &str = "mail-row-00000000-0000-0000-0000-000000000384";
const LAST_ROW: &str = "mail-row-00000000-0000-0000-0000-0000000003a1";
const NEXT_ROW: &str = "mail-row-00000000-0000-0000-0000-0000000003a2";
const NEW_ROW: &str = "mail-row-00000000-0000-0000-0000-0000000003a4";
const PEER_ROW: &str = "mail-row-00000000-0000-0000-0000-0000000003a5";
const WORKSPACE_FOLDER: &str = "mail-folder-00000000-0000-0000-0000-000000000324";

/// Запоминает прочитанные страницы и управляет одиночным поздним ответом A.
#[derive(Default)]
pub(super) struct Fixture {
    first: AtomicUsize,                // Сколько запросов первой страницы A пришло.
    continuation: AtomicUsize,         // Число запросов следующей страницы A.
    details: AtomicUsize,              // Попытки открыть письмо A.
    filters: AtomicUsize,              // Запросы списка с read=false.
    local: AtomicUsize,                // Чтения собственной папки по UUID.
    delayed: Option<Delayed>,          // Включается в сценарии быстрых переключений.
    writing: Option<write::Fixture>,   // Включает хранимые сервером флаги и папки.
    compose: Option<compose::Fixture>, // Серверный редактор, черновики и очередь SMTP.
    attachments: Option<attachments::Fixture>, // Метаданные и файлы открытого письма.
    background: Option<background::Fixture>, // Управляемая сводка входящих для двух входов.
    warm: Option<warm_restore::Fixture>, // Управляет сверкой тёплого списка.
    connect_mode: AtomicBool,          // Пустой каталог для проверки подключения в UI.
    connect_directory_gets: AtomicUsize, // Чтения списка ящиков в сценарии подключения.
    connected_mailbox: Mutex<Option<Value>>, // Только ответ локального API, без пароля.
    connect_posts: AtomicUsize,        // Число POST, включая запрос с потерянным ответом.
    lost_connect: AtomicBool,          // Сервер сохранил ящик, но не подтвердил запись.
    confirm_mode: AtomicUsize, // 0 — карточка пока не видна, 1 — 403, 2 — карточка доступна.
    successful_confirms: AtomicUsize, // Число прочитанных карточек исходного ящика.
    denied_confirms: AtomicUsize, // Сколько проверок UUID получили 403.
}

/// Останавливает первый ответ A до смены аккаунта и открытия почты снова.
struct Delayed {
    wait: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает ровно первый ответ A.
    returned: AtomicBool, // Сервер дождался разрешения и вернул старую страницу.
}

/// Проверяет, что путь относится к API чтения почты.
pub(super) fn handles(path: &str) -> bool {
    path.starts_with(BOXES)
        || path.starts_with(FOLDERS)
        || path.starts_with(MESSAGES)
        || compose::handles(path)
        || attachments::handles(path)
}

impl Fixture {
    /// Возвращает канонические JSON-ресурсы и проверяет пользователя и параметры.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        if let Some(warm) = &self.warm {
            warm.count_directory(&request, owner);
        }
        if request.method() == Method::POST && request.uri().path() == BOXES {
            assert!(self.connect_mode.load(Ordering::SeqCst));
            let body = request.into_body().collect().await.unwrap().to_bytes();
            let mut posted: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(posted["provider"], "imap_smtp");
            let id = posted["uuid"].as_str().expect("UUID запроса").to_owned();
            let mut settings = posted["settings"].take();
            assert_eq!(settings["password"], "loopback-secret");
            settings.as_object_mut().unwrap().remove("password");
            let row = json!({"uuid": id, "project_id": PROJECT, "provider": "imap_smtp",
                "capabilities": ["mail"], "disabled": false, "status": "syncing",
                "settings": settings});
            self.connect_posts.fetch_add(1, Ordering::SeqCst);
            *self.connected_mailbox.lock().unwrap() = Some(row.clone());
            if self.lost_connect.load(Ordering::SeqCst) {
                return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
            }
            return json_response(StatusCode::CREATED, row);
        }
        if self.connect_mode.load(Ordering::SeqCst) && request.uri().path() == FOLDERS {
            return json_response(StatusCode::OK, json!([]));
        }
        if self.connect_mode.load(Ordering::SeqCst) && request.uri().path() == DRAFTS {
            assert_eq!(request.method(), Method::GET);
            assert_eq!(
                query_value(&request, "q"),
                Some("external_account_uuid+%3D+null")
            );
            let mut draft = row(FIRST, WORKSPACE);
            draft["draft"] = json!(true);
            draft["delivery_status"] = json!("draft");
            draft["updated_at"] = draft["created_at"].clone();
            return json_response(StatusCode::OK, json!([draft]));
        }
        if request.uri().path() == FOLDERS && query_value(&request, "kind") == Some("inbox") {
            if let Some(warm) = &self.warm {
                return warm.summary();
            }
            return self.background.as_ref().map_or_else(
                || json_response(StatusCode::OK, json!([])),
                |fixture| fixture.summary(owner),
            );
        }
        if request.uri().path() == FOLDERS
            && owner == USER
            && let Some(background) = &self.background
        {
            return background.directory();
        }
        if let Some(attachments) = &self.attachments {
            if attachments::handles_upload(&request) {
                return attachments.upload(request, owner).await;
            }
            if let Some(reply) = attachments.respond(&request, owner) {
                return reply;
            }
        }
        if let Some(compose) = &self.compose {
            return compose.respond(request, owner).await;
        }
        if let Some(writing) = &self.writing {
            return writing.respond(request, owner).await;
        }
        assert_eq!(request.method(), Method::GET);
        match request.uri().path() {
            BOXES => {
                if self.connect_mode.load(Ordering::SeqCst) {
                    self.connect_directory_gets.fetch_add(1, Ordering::SeqCst);
                    if self.lost_connect.load(Ordering::SeqCst)
                        && self.confirm_mode.load(Ordering::SeqCst) < 2
                    {
                        return json_response(StatusCode::OK, json!([]));
                    }
                    let items = self
                        .connected_mailbox
                        .lock()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .collect::<Vec<_>>();
                    return json_response(StatusCode::OK, json!(items));
                }
                let items = if owner == USER {
                    json!([{
                        "uuid": MAILBOX, "project_id": PROJECT, "provider": "imap_smtp",
                        "capabilities": ["mail"], "disabled": false, "status": "active",
                        "settings": {"email": "alpha@fixture.test"}
                    }])
                } else {
                    json!([])
                };
                json_response(StatusCode::OK, items)
            }
            FOLDERS => {
                let local = json!({"uuid": WORKSPACE, "project_id": PROJECT,
                    "name": "Local folders", "kind": "custom", "unread_count": 2 });
                let has_external_folders = self
                    .warm
                    .as_ref()
                    .is_none_or(|warm| !warm.removed_external_folders.load(Ordering::SeqCst));
                let items = if owner == USER && has_external_folders {
                    json!([
                        {"uuid": ARCHIVE, "project_id": PROJECT, "external_account_uuid": MAILBOX,
                         "name": "Archive", "kind": "archive", "unread_count": 1},
                        {"uuid": INBOX, "project_id": PROJECT, "external_account_uuid": MAILBOX,
                         "name": "Inbox", "kind": "inbox", "unread_count": 12},
                        local,
                    ])
                } else {
                    json!([local])
                };
                json_response(StatusCode::OK, items)
            }
            MESSAGES => self.list(&request, owner).await,
            path if path.starts_with(BOXES) => {
                if self.lost_connect.load(Ordering::SeqCst) {
                    match self.confirm_mode.load(Ordering::SeqCst) {
                        0 => return json_response(StatusCode::NOT_FOUND, Value::Null),
                        1 => {
                            self.denied_confirms.fetch_add(1, Ordering::SeqCst);
                            return json_response(StatusCode::FORBIDDEN, Value::Null);
                        }
                        _ => {}
                    }
                }
                self.connected_mailbox
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|row| row["uuid"].as_str() == path.strip_prefix(BOXES))
                    .map_or_else(
                        || json_response(StatusCode::NOT_FOUND, Value::Null),
                        |row| {
                            self.successful_confirms.fetch_add(1, Ordering::SeqCst);
                            json_response(StatusCode::OK, row.clone())
                        },
                    )
            }
            path => {
                assert_eq!(owner, USER);
                let id: Uuid = path[MESSAGES.len()..]
                    .parse()
                    .expect("UUID открываемого письма");
                assert_eq!(id.as_u128(), FIRST);
                let count = self.details.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null)
                } else {
                    json_response(StatusCode::OK, row(FIRST, INBOX))
                }
            }
        }
    }

    /// Отдаёт первую страницу, контролируемое продолжение или выдачу другого входа.
    async fn list(&self, request: &Request<Incoming>, owner: &str) -> Response<Full<Bytes>> {
        assert_eq!(query_value(request, "page_limit"), Some("30"));
        let folder = query_value(request, "folder_uuid").expect("папка выбрана через UUID");
        if owner == PEER {
            assert_eq!(folder, WORKSPACE);
            return json_response(StatusCode::OK, json!([row(NEXT + 3, WORKSPACE)]));
        }
        if folder == WORKSPACE {
            self.local.fetch_add(1, Ordering::SeqCst);
            return json_response(StatusCode::OK, json!([]));
        }
        assert_eq!(folder, INBOX);
        if query_value(request, "read") == Some("false") {
            self.filters.fetch_add(1, Ordering::SeqCst);
            return json_response(StatusCode::OK, json!([]));
        }
        assert_eq!(query_value(request, "read"), None);
        if let Some(marker) = query_value(request, "page_marker") {
            assert_eq!(marker.parse::<Uuid>().unwrap().as_u128(), LAST);
            return match self.continuation.fetch_add(1, Ordering::SeqCst) {
                0 => json_response(StatusCode::NOT_FOUND, Value::Null),
                1 => json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null),
                _ => json_response(StatusCode::OK, json!([row(LAST, INBOX), row(NEXT, INBOX)])),
            };
        }
        self.first.fetch_add(1, Ordering::SeqCst);
        if let Some(warm) = &self.warm {
            return warm.list(folder).await;
        }
        if let Some(delayed) = &self.delayed {
            let wait = delayed.wait.lock().unwrap().take();
            let id = if let Some(wait) = wait {
                let _ = wait.await;
                delayed.returned.store(true, Ordering::SeqCst);
                NEXT + 1
            } else {
                NEXT + 2
            };
            return json_response(StatusCode::OK, json!([row(id, INBOX)]));
        }
        let mut response = json_response(
            StatusCode::OK,
            Value::Array((FIRST..=LAST).map(|id| row(id, INBOX)).collect()),
        );
        response.headers_mut().insert(
            "X-Pagination-Marker",
            Uuid::from_u128(LAST).to_string().parse().unwrap(),
        );
        response
    }
}

/// Готовит письмо с общими данными для списка и карточки.
fn row(id: u128, folder: &str) -> Value {
    json!({
        "uuid": Uuid::from_u128(id), "project_id": PROJECT, "folder_uuid": folder,
        "external_account_uuid": (folder != WORKSPACE).then_some(MAILBOX),
        "created_at": "2026-11-21T02:50:00Z",
        "from_address": "sender@fixture.test", "to_addresses": ["reader@fixture.test"],
        "cc_addresses": [], "bcc_addresses": [], "subject": format!("Письмо {id}"),
        "read": true, "starred": id == FIRST, "draft": false, "delivery_status": "received",
        "attachment_urns": [], "payload": {"kind": "multipart", "parts": [
            {"kind": "html", "content": "<p>Получено по HTTPS</p>"}
        ]},
    })
}

/// Открывает штатную почту после готовности профиля и общей панели.
fn open_mail(ui: &mut VisualTestContext) {
    click(ui, "workspace-top-bar-mail");
    until(
        ui,
        "показана рабочая область почты",
        |ui| ui.debug_bounds("workspace-section-mail").is_some(),
    );
}

/// Прокручивает текущий список до кнопки продолжения.
fn scroll_to_tail(ui: &mut VisualTestContext) {
    let position = ui
        .debug_bounds("mail-message-scroll")
        .expect("прокручиваемая почта")
        .center();
    ui.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    ui.run_until_parked();
}

/// Читает текущую рабочую страницу. Координаты GPUI хранятся даже после ухода со страницы.
fn with_page<T>(
    ui: &VisualTestContext,
    client: &Entity<Client>,
    read: impl FnOnce(&LiveMail) -> T,
) -> T {
    ui.read(|app| {
        read(
            client
                .read(app)
                .mail
                .as_ref()
                .expect("почта открыта")
                .read(app),
        )
    })
}

/// Открывает пустую почту из общего окна и ждёт кнопку подключения.
fn open_empty_mail<'a>(
    cx: &'a mut TestAppContext,
    server: &Server,
    profile: &std::path::Path,
) -> (Entity<Client>, &'a mut VisualTestContext) {
    cx.update(bind_keys);
    let account = saved_account(server, USER, Uuid::nil());
    let (runtime, events) = start_runtime(profile, account);
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "профиль вошёл в Workspace", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(
        ui,
        "кнопка подключения видна в центре пустой почты",
        |ui| {
            with_page(ui, &client, LiveMail::tested_empty_directory)
                && ui.debug_bounds("mail-connect-mailbox-empty").is_some()
        },
    );
    (client, ui)
}

/// Запускает локальный сервер с пустым каталогом и черновиком Workspace.
fn empty_mail_server() -> Server {
    let fixture = Fixture::default();
    fixture.connect_mode.store(true, Ordering::SeqCst);
    Server::serve(Received {
        mail: Some(fixture),
        ..Received::default()
    })
}

/// Показывает серверный черновик Workspace даже без подключённого ящика.
#[gpui::test]
fn opens_workspace_drafts_without_mailboxes(cx: &mut TestAppContext) {
    let server = empty_mail_server();
    let profile = tempfile::tempdir().unwrap();
    let (_, ui) = open_empty_mail(cx, &server, profile.path());
    click(ui, "mail-server-drafts");
    until(
        ui,
        "черновик Workspace виден в списке",
        |ui| {
            ui.debug_bounds("mail-draft-00000000-0000-0000-0000-000000000384")
                .is_some()
        },
    );
}

/// Открывает подключение из пустой почты и показывает подтверждённое состояние.
#[gpui::test]
fn connects_mailbox_from_empty_mail_and_shows_server_status(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = empty_mail_server();
    let fixture = server.state.mail.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui) = open_empty_mail(cx, &server, profile.path());
    click(ui, "mail-connect-mailbox-empty");
    until(
        ui,
        "форма подключения открыта",
        |ui| ui.debug_bounds("mail-mailbox-form").is_some(),
    );
    fill_connection(ui);
    click(ui, "mail-mailbox-form-submit");
    until(
        ui,
        "сервер принял данные подключения",
        |_| fixture.connected_mailbox.lock().unwrap().is_some(),
    );
    let row = fixture
        .connected_mailbox
        .lock()
        .unwrap()
        .clone()
        .expect("локальный сервер сохранил подключение");
    until(
        ui,
        "подтверждённый ящик показан со статусом синхронизации",
        |ui| {
            with_page(ui, &client, |page| {
                page.tested_mailbox_status("new@fixture.test")
                    == Some(workspace_core::mail::MailboxStatus::Syncing)
            })
        },
    );
    assert_eq!(row["status"], "syncing");
    assert!(row.to_string().contains("new@fixture.test"));
    assert!(!row.to_string().contains("loopback-secret"));

    let reads = fixture.connect_directory_gets.load(Ordering::SeqCst);
    assert_eq!(reads, 1);
    let id = row["uuid"].as_str().unwrap().parse().unwrap();
    click(ui, "workspace-top-bar-chats");
    until(
        ui,
        "почтовая страница закрыта до фоновой сверки",
        |ui| ui.read(|app| client.read(app).mail.is_none()),
    );
    fixture.connected_mailbox.lock().unwrap().as_mut().unwrap()["status"] = json!("active");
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
        });
    });
    assert_eq!(fixture.connect_directory_gets.load(Ordering::SeqCst), reads);

    open_mail(ui);
    assert_eq!(
        with_page(ui, &client, |page| page
            .tested_mailbox_status("new@fixture.test")),
        Some(workspace_core::mail::MailboxStatus::Syncing)
    );
    until(
        ui,
        "одна сверка показала готовый ящик после возврата",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, |page| {
                page.tested_mailbox_status("new@fixture.test")
            }) == Some(workspace_core::mail::MailboxStatus::Active)
        },
    );
    clock.advance_clock(Duration::from_millis(120));
    ui.run_until_parked();
    assert_eq!(
        fixture.connect_directory_gets.load(Ordering::SeqCst),
        reads + 1
    );
    assert_eq!(fixture.connect_posts.load(Ordering::SeqCst), 1);
}

/// Заполняет форму вымышленными параметрами через обычный ввод.
fn fill_connection(ui: &mut VisualTestContext) {
    for (selector, value) in [
        ("mail-mailbox-email", "new@fixture.test"),
        ("mail-mailbox-password", "loopback-secret"),
        ("mail-mailbox-imap-host", "imap.fixture.test"),
        ("mail-mailbox-smtp-host", "smtp.fixture.test"),
    ] {
        let bounds = ui.debug_bounds(selector).expect("поле формы подключения");
        ui.simulate_click(bounds.center(), Modifiers::none());
        ui.simulate_input(value);
    }
}

/// Повторяет исходный UUID после отказа в доступе и пересоздания экрана.
#[gpui::test]
fn resumes_mailbox_attempt_after_forbidden_and_leaving_mail(cx: &mut TestAppContext) {
    let server = empty_mail_server();
    let fixture = server.state.mail.as_ref().unwrap();
    fixture.lost_connect.store(true, Ordering::SeqCst);
    let profile = tempfile::tempdir().unwrap();
    let (client, ui) = open_empty_mail(cx, &server, profile.path());
    click(ui, "mail-connect-mailbox-empty");
    until(
        ui,
        "форма подключения открыта",
        |ui| ui.debug_bounds("mail-mailbox-form").is_some(),
    );
    fill_connection(ui);
    click(ui, "mail-mailbox-form-submit");
    until(
        ui,
        "результат первого POST не подтверждён",
        |ui| ui.debug_bounds("mail-mailbox-form-check").is_some(),
    );
    fixture.confirm_mode.store(1, Ordering::SeqCst);
    click(ui, "mail-mailbox-password");
    ui.simulate_input("loopback-secret");
    click(ui, "mail-mailbox-form-submit");
    until(ui, "403 оставил кнопку сверки", |ui| {
        fixture.denied_confirms.load(Ordering::SeqCst) == 1
            && ui.debug_bounds("mail-mailbox-form-check").is_some()
    });
    click(ui, "mail-mailbox-form-cancel");
    until(ui, "первая форма закрыта", |ui| {
        !with_page(ui, &client, LiveMail::tested_mailbox_form_open)
    });
    click(ui, "workspace-top-bar-chats");
    until(
        ui,
        "почтовая страница освобождена",
        |ui| ui.read(|app| client.read(app).mail.is_none()),
    );
    open_mail(ui);
    until(ui, "новый каталог почты готов", |ui| {
        with_page(ui, &client, LiveMail::tested_empty_directory)
    });
    ui.update(|window, app| window.draw(app).clear());
    click(ui, "mail-connect-mailbox-empty");
    until(
        ui,
        "открыта новая форма подключения",
        |ui| with_page(ui, &client, LiveMail::tested_mailbox_form_open),
    );
    ui.update(|window, app| window.draw(app).clear());
    assert!(
        ui.debug_bounds("mail-mailbox-form-check").is_some(),
        "новая форма должна предложить сверку"
    );
    fixture.confirm_mode.store(2, Ordering::SeqCst);
    ui.update(|window, app| window.draw(app).clear());
    click(ui, "mail-mailbox-form-check");
    until(
        ui,
        "сервер вернул карточку исходного UUID",
        |_| fixture.successful_confirms.load(Ordering::SeqCst) == 1,
    );
    until(
        ui,
        "сервер подтвердил исходный ящик",
        |ui| {
            with_page(ui, &client, |page| {
                page.tested_mailbox_status("new@fixture.test")
                    == Some(workspace_core::mail::MailboxStatus::Syncing)
            })
        },
    );
    assert!(!with_page(ui, &client, LiveMail::tested_mailbox_form_open));
    assert_eq!(fixture.connect_posts.load(Ordering::SeqCst), 1);
}

/// Проходит от вкладки почты до карточки, повтора и следующей страницы.
#[gpui::test]
fn opens_mail_loads_pages_retries_and_preserves_back_focus(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        mail: Some(Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.mail.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "профиль вошёл в Workspace", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(
        ui,
        "почта получила входящие из первого ящика",
        |ui| ui.debug_bounds(FIRST_ROW).is_some(),
    );
    assert!(ui.debug_bounds("mail-sidebar").is_some());
    assert!(ui.debug_bounds("mail-compose").is_some());
    assert!(ui.debug_bounds("mail-search-box").is_none());
    assert!(ui.debug_bounds("mail-row-demo-1").is_none());
    ui.read(|app| {
        let mail = client.read(app).mail.as_ref().unwrap().read(app);
        assert_eq!(mail.tested_folder_unread(INBOX.parse().unwrap()), Some(12));
    });

    click(ui, FIRST_ROW);
    until(
        ui,
        "первая загрузка письма временно недоступна",
        |ui| ui.debug_bounds("mail-reader-failed").is_some(),
    );
    click(ui, "reader-retry");
    until(
        ui,
        "повтор запроса карточки дошёл до HTTPS",
        |_| fixture.details.load(Ordering::SeqCst) == 2,
    );
    until(
        ui,
        "письмо открыто после повтора",
        |ui| {
            ui.debug_bounds("mail-reader-content").is_some()
                && with_page(ui, &client, LiveMail::tested_reading)
                    == Some((Uuid::from_u128(FIRST), true))
        },
    );
    assert!(ui.debug_bounds("reader-reply").is_some());
    assert!(ui.debug_bounds("reader-file").is_none());
    press_enter(ui);
    until(
        ui,
        "Enter на Back вернул сохранённый список",
        |ui| with_page(ui, &client, LiveMail::tested_reading).is_none(),
    );
    ui.update(|window, app| {
        window.draw(app).clear();
        let page = client.read(app).mail.as_ref().unwrap().read(app);
        assert!(page.tested_row_focused(Uuid::from_u128(FIRST), window));
    });
    press_enter(ui);
    until(
        ui,
        "Enter на восстановленном фокусе отправил GET карточки",
        |_| fixture.details.load(Ordering::SeqCst) == 3,
    );
    until(
        ui,
        "Enter повторно открыл исходную строку",
        |ui| {
            with_page(ui, &client, LiveMail::tested_reading) == Some((Uuid::from_u128(FIRST), true))
        },
    );
    click(ui, "reader-back");
    until(
        ui,
        "возврат не перечитал первую страницу",
        |ui| with_page(ui, &client, LiveMail::tested_reading).is_none(),
    );
    assert_eq!(fixture.first.load(Ordering::SeqCst), 1);

    scroll_to_tail(ui);
    click(ui, "mail-load-more");
    until(
        ui,
        "устаревший маркер требует обновить список",
        |ui| ui.debug_bounds("mail-list-refresh").is_some(),
    );
    assert!(ui.debug_bounds(LAST_ROW).is_some());
    scroll_to_tail(ui);
    click(ui, "mail-list-refresh");
    until(
        ui,
        "обновлённая первая страница показана с начала",
        |ui| {
            fixture.first.load(Ordering::SeqCst) == 2
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    scroll_to_tail(ui);
    click(ui, "mail-load-more");
    until(
        ui,
        "ошибка догрузки сохранила прежние письма",
        |ui| ui.debug_bounds("mail-list-retry").is_some(),
    );
    assert!(ui.debug_bounds(LAST_ROW).is_some());
    scroll_to_tail(ui);
    click(ui, "mail-list-retry");
    until(
        ui,
        "повтор догрузки дошёл до HTTPS",
        |_| fixture.continuation.load(Ordering::SeqCst) == 3,
    );
    until(
        ui,
        "следующая страница добавилась в список",
        |ui| with_page(ui, &client, LiveMail::tested_list_ready),
    );
    ui.read(|app| {
        let mail = client.read(app).mail.as_ref().unwrap().read(app);
        assert_eq!(
            mail.tested_row_ids(),
            (FIRST..=NEXT).map(Uuid::from_u128).collect::<Vec<_>>()
        );
    });
    scroll_to_tail(ui);
    assert!(ui.debug_bounds(NEXT_ROW).is_some());

    click(ui, "mail-filter-1");
    until(
        ui,
        "сегмент непрочитанных загрузил новый пустой список",
        |ui| {
            fixture.filters.load(Ordering::SeqCst) == 1
                && ui.debug_bounds("mail-list-empty").is_some()
        },
    );
    assert!(with_page(ui, &client, LiveMail::tested_row_ids).is_empty());
    click(ui, WORKSPACE_FOLDER);
    until(
        ui,
        "папка Workspace открылась по своему UUID",
        |ui| {
            fixture.local.load(Ordering::SeqCst) == 1
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Меняет A → B → A при задержанной странице и проверяет актуальный экран и сессию.
#[gpui::test]
fn ignores_delayed_mail_after_account_and_session_changes(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release, wait) = oneshot::channel();
    let server = Server::serve(Received {
        mail: Some(Fixture {
            delayed: Some(Delayed {
                wait: Mutex::new(Some(wait)),
                returned: AtomicBool::new(false),
            }),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server.state.mail.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id.clone();
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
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
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "оба аккаунта подключились к Workspace",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );
    open_mail(ui);
    until(
        ui,
        "первый список A ожидает ответа",
        |_| fixture.first.load(Ordering::SeqCst) == 1,
    );
    let old_screen = ui.read(|app| client.read(app).mail.as_ref().unwrap().downgrade());
    click_account_button(&client, ui, &b_id);
    until(
        ui,
        "переключатель аккаунта B открыл чаты",
        |ui| ui.read(|app| client.read(app).section == TopBarSection::Chats),
    );
    open_mail(ui);
    until(
        ui,
        "теперь видна почта папки Workspace аккаунта B",
        |ui| ui.debug_bounds(PEER_ROW).is_some(),
    );
    assert_eq!(
        with_page(ui, &client, LiveMail::tested_row_ids),
        [Uuid::from_u128(NEXT + 3)]
    );
    click_account_button(&client, ui, &a_id);
    until(
        ui,
        "переключатель аккаунта A вернул чаты",
        |ui| ui.read(|app| client.read(app).section == TopBarSection::Chats),
    );
    open_mail(ui);
    until(ui, "новый запрос A отрисован", |ui| {
        ui.debug_bounds(NEW_ROW).is_some()
    });
    // При закрытии страницы запрос может отменить и серверный обработчик.
    if release.send(()).is_ok() {
        until(
            ui,
            "старую страницу A выпустили",
            |_| {
                fixture
                    .delayed
                    .as_ref()
                    .unwrap()
                    .returned
                    .load(Ordering::SeqCst)
            },
        );
    }
    until(
        ui,
        "прошлый экземпляр страницы A освобождён",
        |_| old_screen.upgrade().is_none(),
    );
    with_page(ui, &client, |page| {
        assert_eq!(page.session().owner.account_id, a_id);
        assert_eq!(page.tested_row_ids(), [Uuid::from_u128(NEXT + 2)]);
    });

    click(ui, "workspace-top-bar-chats");
    until(
        ui,
        "готовый список A остался за закрытой страницей",
        |ui| ui.read(|app| client.read(app).mail.is_none()),
    );
    click_account_button(&client, ui, &b_id);
    open_mail(ui);
    assert!(with_page(ui, &client, |page| {
        page.session().owner.account_id == b_id
            && !page.tested_row_ids().contains(&Uuid::from_u128(NEXT + 2))
    }));
    until(
        ui,
        "после смены входа снова видна только почта B",
        |ui| {
            ui.debug_bounds(PEER_ROW).is_some()
                && with_page(ui, &client, LiveMail::tested_row_ids) == [Uuid::from_u128(NEXT + 3)]
        },
    );
    click_account_button(&client, ui, &a_id);
    open_mail(ui);
    until(
        ui,
        "смена входа сбросила тёплый снимок A",
        |ui| fixture.first.load(Ordering::SeqCst) == 3 && ui.debug_bounds(NEW_ROW).is_some(),
    );

    let mut accounts = ui.read(|app| client.read(app).shell.accounts().to_vec());
    let selected = accounts
        .iter()
        .position(|account| account.session.owner.account_id == a_id)
        .unwrap();
    accounts[selected].status = SessionStatus::ReauthenticationRequired;
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_runtime(RuntimeEvent::Accounts(accounts.clone()), cx)
        })
    });
    until(
        ui,
        "утрата активной сессии скрыла её данные",
        |ui| ui.read(|app| client.read(app).mail.is_none()),
    );
    accounts[selected].status = SessionStatus::Active;
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_runtime(RuntimeEvent::Accounts(accounts), cx)
        })
    });
    until(
        ui,
        "активация того же поколения перечитала почту",
        |ui| {
            fixture.first.load(Ordering::SeqCst) == 4
                && with_page(ui, &client, LiveMail::tested_row_ids) == [Uuid::from_u128(NEXT + 2)]
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
