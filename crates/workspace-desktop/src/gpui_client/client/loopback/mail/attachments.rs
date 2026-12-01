//! Проверяет чтение вложения и сохранение оригинала из штатного окна почты.

use sha2::{Digest, Sha256};

use super::*;

const FILE: &str = "7c8d54b9-19d5-4303-881a-39b24b3bc001";
const SECOND_FILE: &str = "7c8d54b9-19d5-4303-881a-39b24b3bc002";
const FILE_ROOT: &str = "/api/workspace/v1/messenger/files/";
const ORIGINAL: &[u8] = b"Workspace attachment\n";
const CARD: &str = "mail-reader-live-attachment";
const FIRST_URN: &str = "urn:file:7c8d54b9-19d5-4303-881a-39b24b3bc001";
const SECOND_URN: &str = "urn:file:7c8d54b9-19d5-4303-881a-39b24b3bc002";
const FIRST_CARD: &str =
    "mail-compose-live-attachment-urn:file:7c8d54b9-19d5-4303-881a-39b24b3bc001";

/// Помнит раздельные запросы метаданных и скачивания.
#[derive(Default)]
pub(super) struct Fixture {
    metadata: AtomicUsize,  // Запросы имени и размера.
    downloads: AtomicUsize, // Запросы оригинальных байтов.
    uploads: AtomicUsize,   // Принятые multipart загрузки владельца.
}

/// Передаёт файловые маршруты тесту почты, когда запущен его сервер.
pub(super) fn handles(path: &str) -> bool {
    path == FILE_ROOT
        || path.strip_prefix(FILE_ROOT).is_some_and(|suffix| {
            suffix == FILE || suffix.strip_suffix("/actions/download") == Some(FILE)
        })
}

/// Выбирает ровно загрузку файлов, которая читает тело HTTP-запроса.
pub(super) fn handles_upload(request: &Request<Incoming>) -> bool {
    request.method() == Method::POST && request.uri().path() == FILE_ROOT
}

impl Fixture {
    /// Проверяет ACL, исходное имя и байты выбранного файла и подтверждает его UUID.
    pub(super) async fn upload(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER);
        assert!(
            request.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains("name=\"acl\"\r\n\r\n{\"mode\":\"owner\"}\r\n"));
        assert!(!body.contains("name=\"stream_uuid\""));
        let (id, name, contents) = match self.uploads.fetch_add(1, Ordering::SeqCst) {
            0 => (FILE, "remove.txt", "Remove this draft attachment"),
            1 => (SECOND_FILE, "keep.txt", "Keep this draft attachment"),
            _ => panic!("лишняя загрузка вложения"),
        };
        assert!(body.contains(&format!("name=\"file\"; filename=\"{name}\"")));
        assert!(body.contains(&format!("\r\n\r\n{contents}\r\n")));
        json_response(
            StatusCode::CREATED,
            json!({
                "uuid": id, "user_uuid": USER, "name": name,
                "content_type": "application/octet-stream", "size_bytes": contents.len(),
                "hash": format!("{:x}", Sha256::digest(contents.as_bytes()))
            }),
        )
    }

    /// Возвращает письмо со ссылкой, метаданные или байты для активного входа.
    pub(super) fn respond(
        &self,
        request: &Request<Incoming>,
        owner: &str,
    ) -> Option<Response<Full<Bytes>>> {
        let path = request.uri().path();
        if request.method() != Method::GET || owner != USER {
            return None;
        }
        let card = format!("{MESSAGES}{}", Uuid::from_u128(FIRST));
        if path == card {
            let mut message = row(FIRST, INBOX);
            message["attachment_urns"] = json!([format!("urn:file:{FILE}?name=ignored")]);
            return Some(json_response(StatusCode::OK, message));
        }
        let file = path.strip_prefix(FILE_ROOT)?;
        if file == FILE {
            assert!(request.uri().query().is_none());
            self.metadata.fetch_add(1, Ordering::SeqCst);
            return Some(json_response(
                StatusCode::OK,
                json!({
                    "uuid": FILE, "user_uuid": USER, "name": "notes.txt",
                    "content_type": "text/plain", "size_bytes": ORIGINAL.len(),
                    "hash": format!("{:x}", Sha256::digest(ORIGINAL))
                }),
            ));
        }
        if file.strip_suffix("/actions/download") == Some(FILE) {
            assert!(request.uri().query().is_none());
            self.downloads.fetch_add(1, Ordering::SeqCst);
            return Some(
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "text/plain")
                    .body(Full::new(Bytes::from_static(ORIGINAL)))
                    .unwrap(),
            );
        }
        None
    }
}

/// Загружает выбранные файлы, удаляет один в редакторе и отправляет второй как вложение.
#[gpui::test]
fn draft_upload_and_removal_reaches_the_send_payload(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            attachments: Some(Fixture::default()),
            compose: Some(super::compose::Fixture::default()),
            ..super::Fixture::default()
        }),
        ..Received::default()
    });
    let responses = server.state.mail.as_ref().unwrap();
    let compose = responses.compose.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let removed = profile.path().join("remove.txt");
    std::fs::write(&removed, b"Remove this draft attachment").unwrap();
    let retained = profile.path().join("keep.txt");
    std::fs::write(&retained, b"Keep this draft attachment").unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "аккаунт вошёл в Workspace", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(ui, "открыт список входящих", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });
    click(ui, "mail-compose");
    until(
        ui,
        "редактор предлагает выбрать вложение",
        |ui| ui.debug_bounds("mail-compose-add-attachment").is_some(),
    );
    for (selector, value) in [
        ("mail-compose-recipient-box-0", "recipient@fixture.test"),
        ("workspace-composer-editor", "Body with one attachment"),
    ] {
        click(ui, selector);
        ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(value.into())));
        ui.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        });
        ui.run_until_parked();
        if selector == "mail-compose-recipient-box-0" {
            press_enter(ui);
        }
    }
    ui.update(|_, app| {
        let page = client.read(app).mail.as_ref().unwrap().clone();
        page.update(app, |page, cx| {
            page.tested_selected_attachments(vec![removed, retained], cx)
        });
    });
    until(
        ui,
        "две подтверждённые ссылки вошли в снимок черновика",
        |_| {
            clock.advance_clock(Duration::from_millis(350));
            compose.draft_has_attachments(&[FIRST_URN, SECOND_URN])
        },
    );
    click(ui, FIRST_CARD);
    until(
        ui,
        "удалённая ссылка исключена из снимка черновика",
        |_| {
            clock.advance_clock(Duration::from_millis(350));
            compose.draft_has_attachments(&[SECOND_URN])
        },
    );
    click(ui, "mail-compose-send-part");
    until(
        ui,
        "SMTP очередь получила только оставленный файл",
        |_| compose.sent_attachments() == Some(json!([SECOND_URN])),
    );
    assert_eq!(
        responses
            .attachments
            .as_ref()
            .unwrap()
            .uploads
            .load(Ordering::SeqCst),
        2
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет, что метаданные не скачивают файл, отмена безвредна, а запись сохраняет оригинал.
#[gpui::test]
fn attachment_download_uses_the_selected_path_and_preserves_existing_files(
    cx: &mut TestAppContext,
) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            attachments: Some(Fixture::default()),
            ..super::Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .attachments
        .as_ref()
        .unwrap();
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
    until(ui, "аккаунт вошёл в Workspace", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    open_mail(ui);
    until(ui, "открыт список входящих", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });
    click(ui, FIRST_ROW);
    until(
        ui,
        "метаданные сделали вложение доступным",
        |ui| ui.debug_bounds(CARD).is_some(),
    );
    assert_eq!(fixture.metadata.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 0);

    click(ui, CARD);
    assert!(ui.did_prompt_for_new_path());
    ui.simulate_new_path_selection(|_| None);
    until(
        ui,
        "отмена вернула доступность вложения",
        |ui| with_page(ui, &client, LiveMail::tested_attachment_idle),
    );
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 0);

    let occupied = profile.path().join("occupied.txt");
    std::fs::write(&occupied, b"Keep me").unwrap();
    click(ui, CARD);
    assert!(ui.did_prompt_for_new_path());
    ui.simulate_new_path_selection(|_| Some(occupied.clone()));
    until(
        ui,
        "занятое имя оставляет доступным выбор другого пути",
        |ui| {
            fixture.downloads.load(Ordering::SeqCst) == 1
                && with_page(ui, &client, LiveMail::tested_attachment_idle)
        },
    );
    assert_eq!(std::fs::read(&occupied).unwrap(), b"Keep me");
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 1);

    let destination = profile.path().join("notes.txt");
    click(ui, CARD);
    assert!(ui.did_prompt_for_new_path());
    ui.simulate_new_path_selection(|_| Some(destination.clone()));
    until(
        ui,
        "в выбранном месте появился подтверждённый оригинал",
        |_| std::fs::read(&destination).ok().as_deref() == Some(ORIGINAL),
    );
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 2);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
