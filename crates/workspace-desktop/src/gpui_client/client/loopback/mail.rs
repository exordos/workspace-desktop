//! Проверяет работу почты из верхней панели через штатные GPUI, RuntimeClient и HTTPS.
//! Синтетический сервер различает запросы двух аккаунтов и может задержать одну страницу.

mod attachments;
mod background;
mod compose;
mod connections;
mod stand;
mod write;

use gpui::{ScrollDelta, ScrollWheelEvent, point};

use super::*;

const BOXES: &str = "/api/workspace/v1/external_accounts/";
const FOLDERS: &str = "/api/workspace/v1/mail/folders/";
const MESSAGES: &str = "/api/workspace/v1/mail/messages/";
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
const OLD_ROW: &str = "mail-row-00000000-0000-0000-0000-0000000003a3";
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
    connections: Option<connections::Fixture>, // Подключения и служебные папки MAIL-011.
    attachments: Option<attachments::Fixture>, // Метаданные и файлы открытого письма.
    background: Option<background::Fixture>, // Управляемая сводка входящих для двух входов.
}

/// Останавливает первый ответ A до смены аккаунта и открытия почты снова.
struct Delayed {
    wait: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает ровно первый ответ A.
    returned: AtomicBool, // Сервер дождался разрешения и вернул старую страницу.
}

/// Проверяет, что путь относится к API чтения почты.
pub(super) fn handles(path: &str) -> bool {
    path == BOXES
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
        if request.uri().path() == FOLDERS && query_value(&request, "kind") == Some("inbox") {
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
        if let Some(connections) = &self.connections {
            return connections.respond(request, owner).await;
        }
        if let Some(writing) = &self.writing {
            return writing.respond(request, owner).await;
        }
        assert_eq!(request.method(), Method::GET);
        match request.uri().path() {
            BOXES => {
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
                let items = if owner == USER {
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
    assert!(ui.debug_bounds(OLD_ROW).is_none());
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
            fixture.first.load(Ordering::SeqCst) == 3
                && with_page(ui, &client, LiveMail::tested_row_ids) == [Uuid::from_u128(NEXT + 2)]
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
