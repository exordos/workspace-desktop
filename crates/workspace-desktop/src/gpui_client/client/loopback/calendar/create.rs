//! Проверяет создание личного события через кнопку Calendar, Core и локальный HTTPS.

use chrono::FixedOffset;
use http_body_util::BodyExt;

use crate::platform::message_time::local_datetime_to_utc;

use super::{
    warm_restore::{
        calendar_state, invalidate_calendar, leave_calendar, open_calendar, open_window,
    },
    *,
};

const TITLE: &str = "Calendar creation test";

/// Удерживает запрос до шага теста.
#[derive(Default)]
struct HeldRequest {
    wait: Mutex<Option<oneshot::Receiver<()>>>, // Разрешение отправить ответ.
    waiting: AtomicBool,                        // Ответ уже ждёт разрешения.
}

impl HeldRequest {
    /// Удерживает ближайший запрос.
    fn hold(&self) -> oneshot::Sender<()> {
        self.waiting.store(false, Ordering::SeqCst);
        let (release, wait) = oneshot::channel();
        *self.wait.lock().unwrap() = Some(wait);
        release
    }

    /// Ждёт тест только для заранее выбранного запроса.
    async fn pause(&self) {
        let wait = self.wait.lock().unwrap().take();
        if let Some(wait) = wait {
            self.waiting.store(true, Ordering::SeqCst);
            let _ = wait.await;
        }
    }

    /// Показывает, что запрос дошёл до сервера.
    fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
    }
}

/// Хранит подтверждённое событие и управляет порядком ответов записи и чтения.
#[derive(Default)]
pub(super) struct Fixture {
    detail_reads: AtomicUsize,    // Сверки сохранённого UUID по GET.
    posts: AtomicUsize,           // Число запросов записи.
    post_response: HeldRequest,   // Барьер первого ответа POST.
    old_read: HeldRequest,        // Барьер ответа GET со старым составом расписания.
    record: Mutex<Option<Value>>, // Сохранённое личное событие A.
}

impl Fixture {
    /// Проверяет форму запроса и отвечает сохранённой записью.
    pub(super) async fn post(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(owner, USER);
        self.posts.fetch_add(1, Ordering::SeqCst);
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let id = Uuid::parse_str(body["uuid"].as_str().unwrap()).unwrap();
        assert_ne!(id, Uuid::nil());
        assert_eq!(body["calendar_uuid"], json!(Uuid::from_u128(A_CALENDAR)));
        let payload = &body["payload"];
        assert_eq!(payload["title"], TITLE);
        assert_eq!(payload["kind"], "event");
        let starts = payload["starts_at"].as_str().unwrap();
        let ends = payload["ends_at"].as_str().unwrap();
        assert!(starts.ends_with('Z') && ends.ends_with('Z'));
        assert!(
            DateTime::parse_from_rfc3339(starts).unwrap()
                < DateTime::parse_from_rfc3339(ends).unwrap()
        );
        let row = json!({
            "uuid": id, "calendar_uuid": body["calendar_uuid"],
            "project_id": PROJECT, "payload": payload,
        });
        *self.record.lock().unwrap() = Some(row.clone());
        self.post_response.pause().await;
        json_response(StatusCode::CREATED, row)
    }

    /// Возвращает сохранённое событие только для запроса его UUID владельцем.
    pub(super) fn detail(&self, owner: &str, id: Uuid) -> Option<Value> {
        if owner != USER {
            return None;
        }
        let row = self.record.lock().unwrap();
        let row = row.as_ref().filter(|row| row["uuid"] == json!(id))?;
        self.detail_reads.fetch_add(1, Ordering::SeqCst);
        Some(row.clone())
    }

    /// Считывает состав диапазона до задержки, как запрос до записи события.
    pub(super) async fn range_snapshot(
        &self,
        owner: &str,
        from: DateTime<FixedOffset>,
        to: DateTime<FixedOffset>,
    ) -> Option<Value> {
        if owner != USER {
            return None;
        }
        let row = self.record.lock().unwrap().clone().filter(|row| {
            let when = |field: &str| {
                DateTime::parse_from_rfc3339(row["payload"][field].as_str().unwrap()).unwrap()
            };
            when("starts_at") < to && when("ends_at") > from
        });
        self.old_read.pause().await;
        row
    }
}

/// Открывает форму штатной кнопкой и ждёт первый кадр.
fn open_event_form(ui: &mut VisualTestContext) {
    click(ui, "calendar-create-event");
    until(ui, "появился заголовок формы", |ui| {
        ui.debug_bounds("calendar-create-title").is_some()
    });
}

/// Вводит заголовок через поле формы.
fn fill_event_title(ui: &mut VisualTestContext) {
    click(ui, "calendar-create-title");
    ui.simulate_input(TITLE);
}

/// Прокручивает второй пикер до видимого поля минут и оставляет цифру в режиме ввода.
fn type_pending_end_minute(ui: &mut VisualTestContext) {
    let title = ui.debug_bounds("dialog-card-title").unwrap();
    let footer = ui.debug_bounds("dialog-card-footer").unwrap();
    // Между заголовком и кнопками находится прокручиваемое тело с отступами 16 px.
    let top = title.bottom() + px(16.);
    let bottom = footer.top() - px(16.);
    let position = point(footer.left() + px(4.), top + (bottom - top) / 2.);
    ui.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    until(
        ui,
        "поле минут конца попало в видимую часть диалога",
        |ui| {
            // При совпадении селекторов карта GPUI хранит последние отрисованные часы.
            ui.debug_bounds("time-picker-minute")
                .is_some_and(|minute| minute.top() >= top && minute.bottom() <= bottom)
        },
    );
    click(ui, "time-picker-minute");
    ui.simulate_keystrokes("7");
}

/// Создаёт событие одним POST, сохраняет его после старого GET и тёплого возврата.
#[gpui::test]
fn calendar_create_remains_visible_after_old_read_and_hot_reentry(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(super::Fixture::empty()),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) = open_window(cx, &runtime, events, account_id);
    open_calendar(ui);
    until(
        ui,
        "исходное пустое расписание готово",
        |ui| {
            fixture.completed_ranges(USER) >= 5
                && calendar_state(ui, &client).load == LoadState::Ready
        },
    );

    let old_range = fixture.create.old_read.hold();
    invalidate_calendar(ui, &client);
    until(
        ui,
        "запрос текущего периода прочитал старое расписание",
        |_| fixture.create.old_read.is_waiting(),
    );

    let date = calendar_state(ui, &client).current_date;
    let post = fixture.create.post_response.hold();
    open_event_form(ui);
    click(ui, "calendar-create-submit");
    until(
        ui,
        "ошибка видна у кнопки без прокрутки",
        |ui| {
            let Some(problem) = ui.debug_bounds("calendar-create-problem") else {
                return false;
            };
            let footer = ui.debug_bounds("dialog-card-footer").unwrap();
            let submit = ui.debug_bounds("calendar-create-submit").unwrap();
            problem.top() >= footer.top() && problem.bottom() <= submit.top()
        },
    );
    assert_eq!(fixture.create.posts.load(Ordering::SeqCst), 0);
    fill_event_title(ui);
    type_pending_end_minute(ui);
    // Нажимаем Save прямо во время однозначного ввода, без Enter и Tab.
    click(ui, "calendar-create-submit");
    until(
        ui,
        "сервер сохранил событие и удерживает ответ",
        |_| fixture.create.post_response.is_waiting(),
    );
    let row = fixture.create.record.lock().unwrap().clone().unwrap();
    let expected_start = local_datetime_to_utc(date.and_hms_opt(9, 0, 0).unwrap()).unwrap();
    let expected_end = local_datetime_to_utc(date.and_hms_opt(10, 7, 0).unwrap()).unwrap();
    assert_eq!(row["payload"]["starts_at"], expected_start.as_str());
    assert_eq!(row["payload"]["ends_at"], expected_end.as_str());

    click(ui, "calendar-create-submit");
    let _ = post.send(());
    let id = Uuid::parse_str(row["uuid"].as_str().unwrap()).unwrap();
    let count = |ui: &VisualTestContext| {
        calendar_state(ui, &client)
            .events
            .iter()
            .filter(|event| event.id == id && event.title == TITLE)
            .count()
    };
    let event_selector = Box::leak(format!("calendar-event-{id}").into_boxed_str());
    until(
        ui,
        "подтверждённое событие видно в расписании",
        |ui| count(ui) == 1 && ui.debug_bounds(event_selector).is_some(),
    );

    let old_range_returned = old_range.send(()).is_ok();
    until(
        ui,
        "запросы расписания завершились",
        |ui| {
            (!old_range_returned || fixture.completed_ranges(USER) >= 6)
                && calendar_state(ui, &client).load == LoadState::Ready
        },
    );
    assert_eq!(count(ui), 1);

    leave_calendar(ui, &client);
    open_calendar(ui);
    until(
        ui,
        "событие возвращается из тёплого расписания",
        |ui| count(ui) == 1,
    );
    assert_eq!(fixture.create.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// После смены аккаунта удержанная запись A не появляется в расписании B.
#[gpui::test]
fn calendar_create_drops_late_confirmation_after_account_switch(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(super::Fixture::empty()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let (runtime, events) = start_with_two_accounts(profile.path(), a, b);
    let (client, ui) = open_window(cx, &runtime, events, account_id_for(&server, USER));
    until(ui, "оба аккаунта готовы", |_| {
        server.state.ready.load(Ordering::SeqCst) >= 2
    });
    open_calendar(ui);
    until(ui, "расписание A готово", |ui| {
        calendar_state(ui, &client).load == LoadState::Ready
    });

    let post = fixture.create.post_response.hold();
    open_event_form(ui);
    fill_event_title(ui);
    click(ui, "calendar-create-submit");
    until(
        ui,
        "сервер удерживает подтверждение события A",
        |_| fixture.create.post_response.is_waiting(),
    );

    click_account(&client, ui, &account_id_for(&server, PEER));
    open_calendar(ui);
    until(ui, "расписание B готово", |ui| {
        fixture.completed_ranges(PEER) >= 5 && calendar_state(ui, &client).load == LoadState::Ready
    });
    let _ = post.send(());
    ui.run_until_parked();
    assert!(calendar_state(ui, &client).events.is_empty());
    assert_eq!(fixture.create.detail_reads.load(Ordering::SeqCst), 0);

    let a_id = account_id_for(&server, USER);
    click_account(&client, ui, &a_id);
    open_calendar(ui);
    until(
        ui,
        "после возврата расписание A готово",
        |ui| calendar_state(ui, &client).load == LoadState::Ready,
    );
    click(ui, "calendar-create-event");
    until(
        ui,
        "форма восстановила попытку A",
        |ui| ui.debug_bounds("calendar-create-submit").is_some(),
    );
    click(ui, "calendar-create-submit");
    let id = Uuid::parse_str(
        fixture.create.record.lock().unwrap().as_ref().unwrap()["uuid"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    until(
        ui,
        "сверка подтвердила то же событие и завершила попытку A",
        |ui| {
            fixture.create.detail_reads.load(Ordering::SeqCst) == 1
                && ui.read(|app| {
                    let client = client.read(app);
                    let session = client.calendar.as_ref().unwrap().read(app).session();
                    !client.calendar_attempts[session].needs_reconcile()
                })
                && calendar_state(ui, &client)
                    .events
                    .iter()
                    .filter(|event| event.id == id && event.title == TITLE)
                    .count()
                    == 1
        },
    );
    assert_eq!(fixture.create.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
