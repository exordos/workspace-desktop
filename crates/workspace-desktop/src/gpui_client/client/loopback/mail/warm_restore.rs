//! Проверяет тёплый возврат в почту через кнопки разделов и управляемые ответы HTTPS.

use workspace_core::{
    mail::{MailChange, MailChangeKind, MailResource},
    sync::{SyncChange, SyncUpdate},
};

use super::*;

/// Считает загрузки страницы отдельно от фоновой сводки и задерживает один ответ списка.
#[derive(Default)]
pub(super) struct Fixture {
    boxes: AtomicUsize,     // Чтения списка подключённых ящиков A.
    folders: AtomicUsize,   // Чтения полного каталога папок A.
    summaries: AtomicUsize, // Чтения фоновой сводки входящих A.
    unread: AtomicUsize,    // Значение для следующего ответа фоновой сводки.
    message: AtomicUsize,   // Номер письма, которое отдаёт следующий запрос списка.
    pub(super) removed_external_folders: AtomicBool, // В каталоге осталась только папка Workspace.
    failure: Mutex<Option<StatusCode>>, // Одноразовая ошибка следующей страницы.
    wait: Mutex<Option<oneshot::Receiver<()>>>, // Барьер для одного запроса списка.
}

impl Fixture {
    /// Учитывает полные каталоги страницы отдельно от фоновой сводки.
    pub(super) fn count_directory(&self, request: &Request<Incoming>, owner: &str) {
        if owner == USER && request.method() == Method::GET {
            match request.uri().path() {
                BOXES => {
                    self.boxes.fetch_add(1, Ordering::SeqCst);
                }
                FOLDERS if query_value(request, "kind").is_none() => {
                    self.folders.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
        }
    }

    /// Отвечает на отдельный запрос фоновой сводки.
    pub(super) fn summary(&self) -> Response<Full<Bytes>> {
        self.summaries.fetch_add(1, Ordering::SeqCst);
        if self.removed_external_folders.load(Ordering::SeqCst) {
            return json_response(StatusCode::OK, json!([]));
        }
        json_response(
            StatusCode::OK,
            json!([{
                "uuid": INBOX, "project_id": PROJECT, "name": "Inbox", "kind": "inbox",
                "unread_count": self.unread.load(Ordering::SeqCst)
            }]),
        )
    }

    /// Фиксирует данные запроса до ожидания, чтобы отличить их от следующей сверки.
    pub(super) async fn list(&self, folder: &str) -> Response<Full<Bytes>> {
        let message = self.message.load(Ordering::SeqCst);
        let failure = self.failure.lock().unwrap().take();
        let wait = self.wait.lock().unwrap().take();
        if let Some(wait) = wait {
            let _ = wait.await;
        }
        failure.map_or_else(
            || json_response(StatusCode::OK, json!([row(message as u128, folder)])),
            |status| json_response(status, Value::Null),
        )
    }

    /// Возвращает число двух видов чтений каталога страницы.
    fn directory_reads(&self) -> (usize, usize) {
        (
            self.boxes.load(Ordering::SeqCst),
            self.folders.load(Ordering::SeqCst),
        )
    }
}

/// Запускает сервер с готовым письмом и отдельной сводкой входящих.
fn serve() -> Server {
    Server::serve(Received {
        mail: Some(super::Fixture {
            warm: Some(Fixture {
                unread: AtomicUsize::new(1),
                message: AtomicUsize::new(FIRST as usize),
                ..Fixture::default()
            }),
            ..super::Fixture::default()
        }),
        ..Received::default()
    })
}

/// Открывает окно с одним активным входом и штатной доставкой событий.
fn open_window<'a>(
    cx: &'a mut TestAppContext,
    server: &Server,
    profile: &std::path::Path,
) -> (RuntimeClient, Entity<Client>, &'a mut VisualTestContext) {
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
    (runtime, client, ui)
}

/// Открывает Мессенджер кнопкой и ждёт удаления страницы почты.
fn leave_mail(ui: &mut VisualTestContext, client: &Entity<Client>) {
    click(ui, "workspace-top-bar-chats");
    until(ui, "страница почты закрыта", |ui| {
        ui.read(|app| client.read(app).mail.is_none())
    });
}

/// Доставляет сигнал о новом письме текущего входа.
fn signal_message(ui: &mut VisualTestContext, client: &Entity<Client>, id: u128) {
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            let session = client.shell.selected().unwrap().clone();
            client.handle_runtime(
                RuntimeEvent::Sync(SyncUpdate {
                    context: session.owner,
                    generation: session.generation,
                    change: SyncChange::MailChanged(MailChange {
                        resource: MailResource::Message,
                        id: Uuid::from_u128(id),
                        kind: MailChangeKind::Created,
                        folder_id: INBOX.parse().ok(),
                        mailbox_id: MAILBOX.parse().ok(),
                    }),
                }),
                cx,
            );
        });
    });
}

/// Свежие строки и подтверждённая пустая выдача видны сразу и не читаются повторно.
#[gpui::test]
fn restores_ready_and_empty_mail_without_page_reads(cx: &mut TestAppContext) {
    let server = serve();
    let mail = server.state.mail.as_ref().unwrap();
    let fixture = mail.warm.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    open_mail(ui);
    until(
        ui,
        "готовый список показывает письмо A",
        |ui| {
            ui.debug_bounds(FIRST_ROW).is_some()
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    let directory = fixture.directory_reads();
    assert_eq!(directory, (1, 1));
    for _ in 0..2 {
        leave_mail(ui, &client);
        open_mail(ui);
        assert!(ui.debug_bounds(FIRST_ROW).is_some());
        assert!(with_page(ui, &client, LiveMail::tested_list_ready));
        assert_eq!(
            with_page(ui, &client, LiveMail::tested_row_ids),
            [Uuid::from_u128(FIRST)]
        );
    }
    assert_eq!(mail.first.load(Ordering::SeqCst), 1);

    click(ui, "mail-filter-1");
    until(
        ui,
        "подтверждена пустая выдача непрочитанных",
        |ui| {
            ui.debug_bounds("mail-list-empty").is_some()
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    leave_mail(ui, &client);
    open_mail(ui);
    assert!(ui.debug_bounds("mail-list-empty").is_some());
    assert!(with_page(ui, &client, LiveMail::tested_list_ready));
    assert!(with_page(ui, &client, LiveMail::tested_row_ids).is_empty());
    assert_eq!(mail.filters.load(Ordering::SeqCst), 1);
    assert_eq!(mail.first.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.directory_reads(), directory);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Сигнал скрытой почте переживает сводку, а сигнал во время сверки даёт ещё один проход.
#[gpui::test]
fn restores_dirty_mail_during_refresh_and_runs_one_trailing_pass(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = serve();
    let mail = server.state.mail.as_ref().unwrap();
    let fixture = mail.warm.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    let summary_ready = |ui: &VisualTestContext, count| {
        ui.read(|app| {
            let client = client.read(app);
            client.tested_mail_summary(client.shell.selected().unwrap()) == Some((count, true))
        })
    };
    until(ui, "первая сводка получена", |ui| {
        clock.advance_clock(Duration::from_millis(120));
        summary_ready(ui, 1)
    });
    open_mail(ui);
    until(ui, "первая страница A видна", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });
    leave_mail(ui, &client);

    fixture.unread.store(2, Ordering::SeqCst);
    fixture.message.store(NEXT as usize, Ordering::SeqCst);
    let (release, wait) = oneshot::channel();
    *fixture.wait.lock().unwrap() = Some(wait);
    let summaries = fixture.summaries.load(Ordering::SeqCst);
    signal_message(ui, &client, NEXT);
    until(
        ui,
        "фоновая сводка обновилась в Мессенджере",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            summary_ready(ui, 2)
        },
    );
    assert_eq!(fixture.summaries.load(Ordering::SeqCst), summaries + 1);
    assert_eq!(mail.first.load(Ordering::SeqCst), 1);

    open_mail(ui);
    assert!(ui.debug_bounds(FIRST_ROW).is_some());
    until(
        ui,
        "сверка дошла до сетевого барьера",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            fixture.wait.lock().unwrap().is_none() && ui.debug_bounds(FIRST_ROW).is_some()
        },
    );
    assert_eq!(mail.first.load(Ordering::SeqCst), 2);

    fixture.unread.store(3, Ordering::SeqCst);
    fixture.message.store((NEXT + 2) as usize, Ordering::SeqCst);
    for _ in 0..3 {
        signal_message(ui, &client, NEXT + 2);
    }
    until(
        ui,
        "сводка обработала сигналы во время сверки",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            summary_ready(ui, 3)
        },
    );
    assert!(ui.debug_bounds(FIRST_ROW).is_some());
    assert_eq!(mail.first.load(Ordering::SeqCst), 2);
    release.send(()).unwrap();
    until(
        ui,
        "повторная сверка показала последнее письмо",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            ui.debug_bounds(NEW_ROW).is_some()
        },
    );
    assert_eq!(mail.first.load(Ordering::SeqCst), 3);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Временная ошибка оставляет строки до ручного повтора, а отказ в доступе убирает их.
#[gpui::test]
fn retries_cached_list_after_temporary_failure_and_discards_it_on_forbidden(
    cx: &mut TestAppContext,
) {
    let clock = cx.background_executor.clone();
    let server = serve();
    let mail = server.state.mail.as_ref().unwrap();
    let fixture = mail.warm.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    open_mail(ui);
    until(
        ui,
        "исходное письмо отрисовано",
        |ui| ui.debug_bounds(FIRST_ROW).is_some(),
    );
    leave_mail(ui, &client);

    fixture.message.store(NEXT as usize, Ordering::SeqCst);
    *fixture.failure.lock().unwrap() = Some(StatusCode::SERVICE_UNAVAILABLE);
    let (release, wait) = oneshot::channel();
    *fixture.wait.lock().unwrap() = Some(wait);
    signal_message(ui, &client, NEXT);
    open_mail(ui);
    assert!(ui.debug_bounds(FIRST_ROW).is_some());
    until(
        ui,
        "запрос сверки задержан перед ответом 503",
        |_| {
            clock.advance_clock(Duration::from_millis(120));
            fixture.wait.lock().unwrap().is_none()
        },
    );
    release.send(()).unwrap();
    until(
        ui,
        "видна кнопка повтора после 503",
        |ui| ui.debug_bounds("mail-list-retry").is_some(),
    );
    assert!(ui.debug_bounds(FIRST_ROW).is_some());
    assert_eq!(mail.first.load(Ordering::SeqCst), 2);

    click(ui, "mail-list-retry");
    until(
        ui,
        "ручной повтор показал новое письмо",
        |ui| ui.debug_bounds(NEXT_ROW).is_some(),
    );
    assert_eq!(
        with_page(ui, &client, LiveMail::tested_row_ids),
        [Uuid::from_u128(NEXT)]
    );
    assert_eq!(mail.first.load(Ordering::SeqCst), 3);

    leave_mail(ui, &client);
    *fixture.failure.lock().unwrap() = Some(StatusCode::FORBIDDEN);
    signal_message(ui, &client, NEXT + 2);
    open_mail(ui);
    until(
        ui,
        "отказ в доступе скрыл сохранённое письмо",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            ui.debug_bounds("mail-list-failed").is_some()
                && with_page(ui, &client, LiveMail::tested_row_ids).is_empty()
        },
    );
    assert_eq!(mail.first.load(Ordering::SeqCst), 4);

    leave_mail(ui, &client);
    let (release, wait) = oneshot::channel();
    *fixture.wait.lock().unwrap() = Some(wait);
    fixture.message.store((NEXT + 2) as usize, Ordering::SeqCst);
    open_mail(ui);
    until(
        ui,
        "новый список ждёт отдельного ответа без прежней строки",
        |ui| {
            fixture.wait.lock().unwrap().is_none() && ui.debug_bounds("mail-list-loading").is_some()
        },
    );
    assert!(with_page(ui, &client, LiveMail::tested_row_ids).is_empty());
    release.send(()).unwrap();
    until(
        ui,
        "после восстановления доступа виден новый список",
        |ui| ui.debug_bounds(NEW_ROW).is_some(),
    );
    assert_eq!(mail.first.load(Ordering::SeqCst), 5);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Полная сверка снимает исчезнувшую папку и один раз запрашивает доступную папку.
#[gpui::test]
fn restores_warm_mail_then_falls_back_when_selected_folder_disappears(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let server = serve();
    let mail = server.state.mail.as_ref().unwrap();
    let fixture = mail.warm.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, client, ui) = open_window(cx, &server, profile.path());
    open_mail(ui);
    until(
        ui,
        "исходная папка показывает письмо",
        |ui| ui.debug_bounds(FIRST_ROW).is_some(),
    );
    leave_mail(ui, &client);

    fixture
        .removed_external_folders
        .store(true, Ordering::SeqCst);
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_runtime(RuntimeEvent::SyncLagged, cx)
        })
    });
    open_mail(ui);
    assert!(ui.debug_bounds(FIRST_ROW).is_some());
    until(
        ui,
        "список доступной папки Workspace загружен",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            mail.local.load(Ordering::SeqCst) == 1
                && ui.debug_bounds("mail-list-empty").is_some()
                && with_page(ui, &client, LiveMail::tested_list_ready)
        },
    );
    assert!(with_page(ui, &client, LiveMail::tested_row_ids).is_empty());
    assert_eq!(mail.first.load(Ordering::SeqCst), 1);
    assert_eq!(mail.local.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.directory_reads(), (2, 2));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
