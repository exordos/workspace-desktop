//! Проверяет настоящее изменение письма и папки от GPUI до локального HTTPS.

use super::*;

const ADD_EXTERNAL: &str = "mail-add-folder-00000000-0000-0000-0000-000000000321";
const TO_ARCHIVE: &str = "reader-move-00000000-0000-0000-0000-000000000322";
const TO_WORKSPACE: &str = "reader-move-00000000-0000-0000-0000-000000000324";
const TRASH: &str = "00000000-0000-0000-0000-000000000326";
const STARRED_FOLDER: &str = "mail-starred-00000000-0000-0000-0000-000000000321";
const INBOX_FOLDER: &str = "mail-folder-00000000-0000-0000-0000-000000000323";

/// Хранит текущую запись письма и папки для всех запросов теста.
struct Records {
    folder: String,               // Фактическая папка письма.
    read: bool,                   // Флаг, подтверждённый сервером.
    starred: bool,                // Флаг, подтверждённый сервером.
    created: Option<Value>,       // Созданная папка, когда POST завершился.
    folder_attempts: Vec<Uuid>,   // Все UUID одного намерения создать папку.
    trash_origin: Option<String>, // Папка, куда сервер возвращает письмо при восстановлении.
    delete_calls: usize,          // Сколько необратимых запросов было принято сервером.
}

/// Имитирует сохранение и контролируемые отказы Workspace API.
pub(super) struct Fixture {
    records: Mutex<Records>,    // Данные, которые видят POST и следующее чтение.
    read_calls: AtomicUsize,    // Число POST read.
    unread_calls: AtomicUsize,  // Число POST unread.
    star_calls: AtomicUsize,    // Первый POST star возвращает временный отказ.
    starred_lists: AtomicUsize, // Число серверных выборок избранного по ящику.
    read_pause: Mutex<Option<oneshot::Receiver<()>>>, // Задерживает единственный начатый POST read.
}

impl Fixture {
    /// Создаёт один непрочитанный входящий элемент.
    fn new(read_pause: Option<oneshot::Receiver<()>>) -> Self {
        Self {
            records: Mutex::new(Records {
                folder: INBOX.into(),
                read: false,
                starred: false,
                created: None,
                folder_attempts: Vec::new(),
                trash_origin: None,
                delete_calls: 0,
            }),
            read_calls: AtomicUsize::new(0),
            unread_calls: AtomicUsize::new(0),
            star_calls: AtomicUsize::new(0),
            starred_lists: AtomicUsize::new(0),
            read_pause: Mutex::new(read_pause),
        }
    }

    /// Применяет запросы к одному проекту и проверяет полный JSON записей.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER);
        let path = request.uri().path().to_owned();
        if request.method() == Method::GET {
            let records = self.records.lock().unwrap();
            let response = match path.as_str() {
                BOXES => json!([{
                    "uuid": MAILBOX, "project_id": PROJECT, "provider": "imap_smtp",
                    "capabilities": ["mail"], "disabled": false, "status": "active",
                    "settings": {"email": "alpha@fixture.test"}
                }]),
                FOLDERS => Value::Array(
                    [
                        folder(INBOX, Some(MAILBOX), &records),
                        folder(ARCHIVE, Some(MAILBOX), &records),
                        folder(TRASH, Some(MAILBOX), &records),
                        folder(WORKSPACE, None, &records),
                    ]
                    .into_iter()
                    .chain(records.created.clone())
                    .collect(),
                ),
                MESSAGES => {
                    let in_scope = if let Some(folder) = query_value(&request, "folder_uuid") {
                        folder == records.folder
                    } else {
                        assert_eq!(
                            query_value(&request, "external_account_uuid"),
                            Some(MAILBOX)
                        );
                        assert_eq!(query_value(&request, "starred"), Some("true"));
                        self.starred_lists.fetch_add(1, Ordering::SeqCst);
                        records.starred
                    };
                    if in_scope
                        && records.delete_calls == 0
                        && (query_value(&request, "read") != Some("false") || !records.read)
                    {
                        json!([message(&records)])
                    } else {
                        json!([])
                    }
                }
                path if path.starts_with(FOLDERS) => {
                    let id = &path[FOLDERS.len()..];
                    if matches!(id, ARCHIVE | INBOX | TRASH) {
                        folder(id, Some(MAILBOX), &records)
                    } else if let Some(created) =
                        records.created.as_ref().filter(|row| row["uuid"] == id)
                    {
                        created.clone()
                    } else {
                        return json_response(StatusCode::NOT_FOUND, Value::Null);
                    }
                }
                path => {
                    assert_eq!(&path[MESSAGES.len()..], Uuid::from_u128(FIRST).to_string());
                    if records.delete_calls != 0 {
                        return json_response(StatusCode::NOT_FOUND, Value::Null);
                    }
                    message(&records)
                }
            };
            return json_response(StatusCode::OK, response);
        }
        if request.method() == Method::DELETE {
            assert_eq!(path, format!("{MESSAGES}{}", Uuid::from_u128(FIRST)));
            let mut records = self.records.lock().unwrap();
            assert_eq!(records.folder, TRASH);
            assert_eq!(records.delete_calls, 0);
            records.delete_calls += 1;
            // Ресурс исчез, но первый ответ команды потерялся.
            return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
        }
        assert_eq!(request.method(), Method::POST);
        let body = request.into_body().collect().await.unwrap().to_bytes();
        if path == FOLDERS {
            let submitted: Value = serde_json::from_slice(&body).unwrap();
            let id: Uuid = submitted["uuid"].as_str().unwrap().parse().unwrap();
            assert_eq!(
                submitted,
                json!({"uuid": id, "kind": "custom", "name": "Проекты", "external_account_uuid": MAILBOX})
            );
            let mut records = self.records.lock().unwrap();
            records.folder_attempts.push(id);
            if records.folder_attempts.len() == 1 {
                return json_response(StatusCode::TOO_MANY_REQUESTS, Value::Null);
            }
            let created = json!({
                "uuid": id, "project_id": PROJECT, "external_account_uuid": MAILBOX,
                "kind": "custom", "name": "Проекты", "unread_count": 0,
            });
            records.created = Some(created.clone());
            return json_response(StatusCode::CREATED, created);
        }
        let id = Uuid::from_u128(FIRST);
        let action = path
            .strip_prefix(&format!("{MESSAGES}{id}/actions/"))
            .unwrap()
            .strip_suffix("/invoke")
            .unwrap();
        if action == "read" {
            assert!(body.is_empty());
            self.read_calls.fetch_add(1, Ordering::SeqCst);
            let wait = self.read_pause.lock().unwrap().take();
            if let Some(wait) = wait {
                wait.await.expect("тест выпустил POST read");
            }
        }
        let mut records = self.records.lock().unwrap();
        match action {
            "read" => records.read = true,
            "unread" => {
                assert!(body.is_empty());
                self.unread_calls.fetch_add(1, Ordering::SeqCst);
                records.read = false;
            }
            "star" => {
                assert!(body.is_empty());
                if self.star_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return json_response(StatusCode::TOO_MANY_REQUESTS, Value::Null);
                }
                records.starred = true;
            }
            "unstar" => records.starred = false,
            "move" => {
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"folder_uuid": ARCHIVE})
                );
                records.folder = ARCHIVE.into();
            }
            "trash" => {
                assert!(body.is_empty());
                assert_ne!(records.folder, TRASH);
                records.trash_origin = Some(std::mem::replace(&mut records.folder, TRASH.into()));
            }
            "restore" => {
                assert!(body.is_empty());
                assert_eq!(records.folder, TRASH);
                records.folder = records
                    .trash_origin
                    .take()
                    .expect("сохранена исходная папка");
            }
            _ => panic!("неожиданная команда почты: {action}"),
        }
        json_response(StatusCode::OK, message(&records))
    }
}

/// Возвращает папку и текущий серверный счётчик входящего письма.
fn folder(id: &str, mailbox: Option<&str>, records: &Records) -> Value {
    let (name, kind) = match id {
        INBOX => ("Inbox", "inbox"),
        ARCHIVE => ("Archive", "archive"),
        TRASH => ("Trash", "trash"),
        _ => ("Workspace", "custom"),
    };
    json!({
        "uuid": id, "project_id": PROJECT, "external_account_uuid": mailbox,
        "name": name, "kind": kind, "unread_count": usize::from(id == records.folder && !records.read && records.delete_calls == 0)
    })
}

/// Возвращает документ письма из текущей папки с подтверждёнными флагами.
fn message(records: &Records) -> Value {
    let mut value = row(FIRST, &records.folder);
    value["read"] = json!(records.read);
    value["starred"] = json!(records.starred);
    value
}

/// Подключает обычное окно к почтовому сценарию с записью.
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
    until(ui, "профиль готов", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(ui, "получена исходная папка", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });
    (runtime, client, ui)
}

/// Проверяет авто-прочтение, повтор звезды, ручное изменение, папку и перенос.
#[gpui::test]
fn confirms_mail_mutations_and_keeps_the_open_body(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            writing: Some(Fixture::new(None)),
            ..super::Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .writing
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    let inbox: Uuid = INBOX.parse().unwrap();
    let archive: Uuid = ARCHIVE.parse().unwrap();
    click(ui, FIRST_ROW);
    until(
        ui,
        "письмо открыто и отмечено на сервере",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, LiveMail::tested_message_status) == Some((true, false, inbox))
                && with_page(ui, &client, |page| page.tested_folder_unread(inbox)) == Some(0)
        },
    );
    assert!(ui.debug_bounds("mail-reader-content").is_some());
    assert_eq!(fixture.read_calls.load(Ordering::SeqCst), 1);
    click(ui, "reader-star");
    until(
        ui,
        "серверный отказ сохранил карточку и показал повтор",
        |ui| ui.debug_bounds("reader-change-retry").is_some(),
    );
    assert_eq!(
        with_page(ui, &client, LiveMail::tested_message_status),
        Some((true, false, inbox))
    );
    click(ui, "reader-change-retry");
    until(
        ui,
        "звёздочка подтверждена после повтора",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, inbox)),
    );
    click(ui, "reader-star");
    until(
        ui,
        "звёздочка снята на сервере",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, false, inbox)),
    );
    click(ui, "reader-read");
    until(
        ui,
        "ручная отметка вернула непрочитанное письмо",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, LiveMail::tested_message_status) == Some((false, false, inbox))
                && with_page(ui, &client, |page| page.tested_folder_unread(inbox)) == Some(1)
        },
    );

    click(ui, ADD_EXTERNAL);
    until(ui, "открыта форма папки", |ui| {
        ui.debug_bounds("mail-save-folder").is_some()
    });
    ui.update(|_, app| {
        // Вставка использует тот же путь ввода, что и системный буфер обмена.
        app.write_to_clipboard(ClipboardItem::new_string("Проекты".into()));
    });
    ui.simulate_keystrokes("secondary-v");
    click(ui, "mail-save-folder");
    until(
        ui,
        "временный отказ оставил форму",
        |ui| ui.debug_bounds("mail-folder-write-failed").is_some(),
    );
    click(ui, "mail-save-folder");
    until(
        ui,
        "папка создана и видна в том же ящике",
        |ui| {
            let records = fixture.records.lock().unwrap();
            records.created.is_some()
                && records.folder_attempts.first().is_some_and(|&id| {
                    with_page(ui, &client, |page| page.tested_folder_unread(id)).is_some()
                })
        },
    );
    {
        let records = fixture.records.lock().unwrap();
        assert_eq!(records.folder_attempts, [records.folder_attempts[0]; 2]);
    }
    click(ui, "reader-move");
    until(
        ui,
        "показаны допустимые назначения",
        |ui| ui.debug_bounds(TO_ARCHIVE).is_some(),
    );
    assert!(ui.debug_bounds(TO_WORKSPACE).is_none());
    click(ui, TO_ARCHIVE);
    until(
        ui,
        "Move дошёл до сервера с допустимой папкой",
        |_| fixture.records.lock().unwrap().folder == ARCHIVE,
    );
    until(
        ui,
        "после переноса подтверждены обе папки, письмо осталось открыто",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, LiveMail::tested_message_status) == Some((false, false, archive))
                && with_page(ui, &client, |page| page.tested_folder_unread(inbox)) == Some(0)
                && with_page(ui, &client, |page| page.tested_folder_unread(archive)) == Some(1)
        },
    );
    assert_eq!(fixture.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.unread_calls.load(Ordering::SeqCst), 1);
    click(ui, "reader-back");
    until(
        ui,
        "в исходной папке больше нет перенесённого письма",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, LiveMail::tested_reading).is_none()
                && with_page(ui, &client, LiveMail::tested_list_ready)
                && with_page(ui, &client, LiveMail::tested_row_ids).is_empty()
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет размещение иконок массовых действий и выполнение команд через почтовый API.
#[gpui::test]
fn mail_bulk_toolbar_stays_in_bounds_and_runs_actions(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            writing: Some(Fixture::new(None)),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .writing
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());

    click(ui, "mail-bulk-toggle");
    ui.run_until_parked();
    click(ui, FIRST_ROW);
    ui.run_until_parked();
    for (width, height) in [(1920., 1080.), (1280., 860.), (700., 600.)] {
        ui.simulate_resize(size(px(width), px(height)));
        ui.run_until_parked();
        let mut bounds = |id| {
            ui.debug_bounds(id)
                .unwrap_or_else(|| panic!("нет элемента {id}"))
        };
        let pane = bounds("mail-list");
        let filters = bounds("mail-filters-group");
        let toggle = bounds("mail-bulk-toggle");
        let archive = bounds("mail-bulk-archive");
        let read = bounds("mail-bulk-read");
        let unstar = bounds("mail-bulk-unstar");
        let row = bounds(FIRST_ROW);
        assert_eq!(toggle.origin.y, filters.origin.y);
        assert_eq!(
            toggle.origin.x,
            filters.origin.x + filters.size.width + px(8.)
        );
        assert_eq!(archive.origin.x, pane.origin.x);
        assert_eq!(
            archive.origin.y,
            filters.origin.y + filters.size.height + px(12.)
        );
        assert_eq!(read.origin.x, archive.origin.x + px(48.));
        assert_eq!(read.size, size(px(40.), px(40.)));
        assert_eq!(
            unstar.origin.x + unstar.size.width,
            pane.origin.x + pane.size.width
        );
        assert!(unstar.origin.y + unstar.size.height <= row.origin.y);
    }

    click(ui, "mail-bulk-read");
    until(
        ui,
        "массовая отметка подтверждена",
        |ui| fixture.records.lock().unwrap().read && ui.debug_bounds("mail-bulk-toggle").is_some(),
    );
    assert_eq!(fixture.read_calls.load(Ordering::SeqCst), 1);
    assert!(with_page(ui, &client, LiveMail::tested_reading).is_none());

    click(ui, "mail-bulk-toggle");
    ui.run_until_parked();
    click(ui, "mail-bulk-all");
    ui.run_until_parked();
    click(ui, "mail-bulk-archive");
    until(
        ui,
        "архив подтверждён и строка исчезла из входящих",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            fixture.records.lock().unwrap().folder == ARCHIVE
                && with_page(ui, &client, LiveMail::tested_list_ready)
                && with_page(ui, &client, LiveMail::tested_row_ids).is_empty()
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет быстрый архив, серверное избранное, восстановление и явное удаление.
#[gpui::test]
fn mail_trash_restore_and_confirmed_delete_share_the_reader(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            writing: Some(Fixture::new(None)),
            ..Default::default()
        }),
        ..Default::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .writing
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    let inbox = INBOX.parse().unwrap();
    let archive = ARCHIVE.parse().unwrap();
    let trash = TRASH.parse().unwrap();
    click(ui, FIRST_ROW);
    until(
        ui,
        "сервер подтвердил открытое письмо",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, false, inbox)),
    );
    click(ui, "reader-star");
    until(
        ui,
        "звезда доступна после временного отказа",
        |ui| ui.debug_bounds("reader-change-retry").is_some(),
    );
    click(ui, "reader-change-retry");
    until(
        ui,
        "звезда сохранена на сервере",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, inbox)),
    );
    click(ui, "reader-back");
    click(ui, STARRED_FOLDER);
    until(
        ui,
        "избранное запрошено по ID этого ящика",
        |ui| {
            fixture.starred_lists.load(Ordering::SeqCst) > 0
                && with_page(ui, &client, LiveMail::tested_list_ready)
                && with_page(ui, &client, LiveMail::tested_row_ids) == [Uuid::from_u128(FIRST)]
        },
    );
    click(ui, FIRST_ROW);
    until(
        ui,
        "из избранного открыто то же письмо",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, inbox)),
    );
    click(ui, "reader-archive");
    until(
        ui,
        "быстрый архив подтвердил перевод в архив ящика",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, archive)),
    );
    click(ui, "reader-trash");
    until(
        ui,
        "сервер переместил письмо в корзину",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, trash)),
    );
    click(ui, "reader-restore");
    until(
        ui,
        "сервер восстановил письмо в его архив",
        |ui| with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, archive)),
    );
    click(ui, "reader-trash");
    until(ui, "письмо снова в корзине", |ui| {
        with_page(ui, &client, LiveMail::tested_message_status) == Some((true, true, trash))
    });
    click(ui, "reader-delete-forever");
    until(
        ui,
        "окно отдельно запрашивает подтверждение",
        |ui| ui.debug_bounds("mail-delete-confirm").is_some(),
    );
    click(ui, "mail-delete-cancel");
    assert_eq!(fixture.records.lock().unwrap().delete_calls, 0);
    click(ui, "reader-delete-forever");
    ui.run_until_parked();
    click(ui, "mail-delete-confirm");
    until(
        ui,
        "потерянный ответ DELETE проверен, карточка и строка исчезли",
        |ui| {
            fixture.records.lock().unwrap().delete_calls == 1
                && with_page(ui, &client, LiveMail::tested_reading).is_none()
                && with_page(ui, &client, LiveMail::tested_row_ids).is_empty()
        },
    );
    click(ui, INBOX_FOLDER);
    until(
        ui,
        "при возврате в исходную папку письмо тоже отсутствует",
        |ui| {
            with_page(ui, &client, LiveMail::tested_list_ready)
                && with_page(ui, &client, LiveMail::tested_row_ids).is_empty()
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет, что начатая отметка переживает уход со страницы и обновляет новую.
#[gpui::test]
fn applies_confirmed_mail_write_after_leaving_and_reopening_section(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (release, waiting) = oneshot::channel();
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            writing: Some(Fixture::new(Some(waiting))),
            ..super::Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .writing
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    let inbox = INBOX.parse().unwrap();
    click(ui, FIRST_ROW);
    until(
        ui,
        "POST read дошёл, а тело уже доступно",
        |ui| {
            fixture.read_calls.load(Ordering::SeqCst) == 1
                && ui.debug_bounds("mail-reader-content").is_some()
        },
    );
    click(ui, "workspace-top-bar-chats");
    until(ui, "старая почта закрыта", |ui| {
        ui.read(|app| client.read(app).mail.is_none())
    });
    open_mail(ui);
    until(
        ui,
        "новая страница прочитала старый счётчик",
        |ui| with_page(ui, &client, |page| page.tested_folder_unread(inbox)) == Some(1),
    );
    release
        .send(())
        .expect("открытая ранее команда всё ещё выполняется");
    until(
        ui,
        "завершение прежней команды обновило новую страницу",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, |page| page.tested_folder_unread(inbox)) == Some(0)
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    assert_eq!(fixture.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
