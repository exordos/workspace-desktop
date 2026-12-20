//! Проверяет быстрый возврат в Calendar через кнопки окна и локальный HTTPS.

use crate::{
    gpui_client::calendar::{CalendarMode, CalendarState, visible_range},
    platform::message_time::{current_local_datetime, local_datetime_to_utc},
};

use super::*;

/// Управляет следующим ответом расписания после холодной загрузки.
#[derive(Default)]
pub(super) struct RangeResponse {
    pub(super) wait: Mutex<Option<oneshot::Receiver<()>>>, // Барьер для единственного запроса A.
    pub(super) catalog_wait: Mutex<Option<oneshot::Receiver<()>>>, // Барьер для каталога A.
    pub(super) failure: Mutex<Option<StatusCode>>,         // Статус одноразовой ошибки A.
    pub(super) crossing: Option<DateTime<chrono::FixedOffset>>, // Граница двух недель для общего события.
    pub(super) event_removed: AtomicBool, // Следующие ответы A больше не содержат событий.
    pub(super) added_calendar: AtomicBool, // В каталоге A появился общий календарь.
    pub(super) added_calendar_empty: bool, // Общий календарь отсутствует в расписании.
    pub(super) added_event_range: Option<DateTime<chrono::FixedOffset>>, // Начало недели общей встречи, если задано.
    pub(super) renamed_calendar: AtomicBool, // Сервер переименовал основной календарь A.
}

/// Открывает окно, подключает события Core и дожидается начального каталога.
pub(super) fn open_window<'a>(
    cx: &'a mut TestAppContext,
    runtime: &RuntimeClient,
    events: RuntimeEvents,
    account_id: workspace_core::context::AccountId,
) -> (Entity<Client>, &'a mut VisualTestContext) {
    cx.update(bind_keys);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(account_id.clone()),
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
    until(ui, "каталог чатов готов", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    (client, ui)
}

/// Клонирует состояние открытой страницы для сравнения до и после перехода.
pub(super) fn calendar_state(ui: &VisualTestContext, client: &Entity<Client>) -> CalendarState {
    ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .clone()
    })
}

/// Возвращает число GET каталога и списка событий отдельно.
fn reads(fixture: &Fixture) -> (usize, usize) {
    (
        fixture.catalog_a.load(Ordering::SeqCst),
        fixture.ranges_a.load(Ordering::SeqCst),
    )
}

/// Нажимает кнопку Calendar и отрисовывает ближайший кадр.
pub(super) fn open_calendar(ui: &mut VisualTestContext) {
    click(ui, "workspace-top-bar-calendar");
    ui.update(|window, app| window.draw(app).clear());
}

/// Закрывает Calendar штатным переходом в Mail.
pub(super) fn leave_calendar(ui: &mut VisualTestContext, client: &Entity<Client>) {
    click(ui, "workspace-top-bar-mail");
    assert!(ui.read(|app| client.read(app).calendar.is_none()));
}

/// Помечает календарь устаревшим через обработчик потери событий.
pub(super) fn invalidate_calendar(ui: &mut VisualTestContext, client: &Entity<Client>) {
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_runtime(RuntimeEvent::SyncLagged, cx)
        });
    });
}

/// Помечает только каталог просроченным, сохраняя свежесть расписания.
fn age_catalog(ui: &mut VisualTestContext, client: &Entity<Client>) {
    ui.update(|_, app| {
        let calendar = client.read(app).calendar.clone().unwrap();
        calendar.update(app, |page, _| page.age_catalog_for_test());
    });
}

/// Находит событие на стыке видимой и соседней недели.
pub(super) fn crossing_event(
    boundary: DateTime<chrono::FixedOffset>,
    from: DateTime<chrono::FixedOffset>,
    to: DateTime<chrono::FixedOffset>,
) -> Option<Value> {
    let start = boundary - Duration::hours(2);
    let end = boundary + Duration::hours(2);
    (start < to && end > from).then(|| event_row(A_CALENDAR, A_EVENT + 90, &start, &end, USER))
}

/// Возвращает UUID события, расположенного в текущем интервале расписания.
fn visible_event_id(state: &CalendarState) -> Uuid {
    let range = visible_range(state.current_date, state.mode);
    state
        .events
        .iter()
        .find(|event| {
            event.starts_at.date() >= range.start && event.starts_at.date() < range.end_exclusive
        })
        .expect("в видимом диапазоне есть событие")
        .id
}

/// Готовит селектор для проверки присутствия строки на ближайшем кадре.
fn event_selector(id: Uuid) -> &'static str {
    Box::leak(format!("calendar-event-{id}").into_boxed_str())
}

/// Проверяет отсутствие события по текущему расписанию.
fn event_is_absent(ui: &VisualTestContext, client: &Entity<Client>, id: Uuid) -> bool {
    // GPUI 0.2.2 оставляет координаты исчезнувших селекторов в карте кадра.
    calendar_state(ui, client)
        .events
        .iter()
        .all(|event| event.id != id)
}

/// Показывает заполненное и пустое расписание с прежним выбором сразу, без GET.
#[gpui::test]
fn restores_ready_and_empty_calendar_without_reads(cx: &mut TestAppContext) {
    for empty in [false, true] {
        let server = Server::serve(Received {
            calendar: Some(if empty {
                Fixture::empty()
            } else {
                Fixture::default()
            }),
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
            "исходная неделя и соседи загружены",
            |ui| {
                fixture.completed_ranges(USER) == 5
                    && calendar_state(ui, &client).load == LoadState::Ready
            },
        );
        assert_eq!(reads(fixture), (1, 5));
        click(ui, "calendar-next");
        until(ui, "готова следующая неделя", |ui| {
            let state = calendar_state(ui, &client);
            state.current_date != state.today
                && state.load == LoadState::Ready
                && fixture.completed_ranges(USER) == 6
        });
        click(ui, "calendar-mode-2");
        until(ui, "готов месячный режим", |ui| {
            let state = calendar_state(ui, &client);
            state.mode == CalendarMode::Month
                && state.load == LoadState::Ready
                && fixture.completed_ranges(USER) == 7
        });
        if empty {
            let row =
                Box::leak(format!("calendar-row-{}", Uuid::from_u128(A_CALENDAR)).into_boxed_str());
            click(ui, row);
            assert!(!calendar_state(ui, &client).calendars[0].visible);
        }
        let before = calendar_state(ui, &client);
        let event = (!empty).then(|| event_selector(visible_event_id(&before)));
        let before_reads = reads(fixture);
        let before_details = fixture.details_a.load(Ordering::SeqCst);
        let before_caldav = fixture.caldav_reads.load(Ordering::SeqCst);
        for _ in 0..2 {
            leave_calendar(ui, &client);
            open_calendar(ui);
            let restored = calendar_state(ui, &client);
            assert_eq!(restored.current_date, before.current_date);
            assert_eq!(restored.mode, before.mode);
            assert_eq!(restored.calendars, before.calendars);
            assert_eq!(restored.events, before.events);
            assert_eq!(restored.load, LoadState::Ready);
            assert_eq!(restored.events.is_empty(), empty);
            if let Some(event) = event {
                assert!(ui.debug_bounds(event).is_some());
            }
            ui.run_until_parked();
            assert_eq!(reads(fixture), before_reads);
            assert_eq!(fixture.details_a.load(Ordering::SeqCst), before_details);
            assert_eq!(fixture.caldav_reads.load(Ordering::SeqCst), before_caldav);
        }
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }
}

/// Возвращает селектор календаря в боковой панели.
fn calendar_selector(id: u128) -> &'static str {
    Box::leak(format!("calendar-row-{}", Uuid::from_u128(id)).into_boxed_str())
}

/// Показывает новый календарь со встречей после одной фоновой сверки каталога и периода.
#[gpui::test]
fn restores_calendar_then_reconciles_changed_catalog(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(Fixture::default()),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) = open_window(cx, &runtime, events, account_id);
    let first = calendar_selector(A_CALENDAR);
    let added = calendar_selector(ADDED_CALENDAR);
    let added_event = event_selector(Uuid::from_u128(ADDED_EVENT));
    open_calendar(ui);
    until(
        ui,
        "исходный каталог и недели готовы",
        |ui| {
            let state = calendar_state(ui, &client);
            state.load == LoadState::Ready
                && state.events.len() == 5
                && ui.debug_bounds(first).is_some()
        },
    );
    click(ui, first);
    let original = calendar_state(ui, &client);
    assert_eq!(original.calendars.len(), 1);
    assert!(!original.calendars[0].visible);
    assert_eq!(reads(fixture), (1, 5));

    leave_calendar(ui, &client);
    fixture.warm.added_calendar.store(true, Ordering::SeqCst);
    let (release, wait) = oneshot::channel();
    *fixture.warm.catalog_wait.lock().unwrap() = Some(wait);
    for _ in 0..3 {
        invalidate_calendar(ui, &client);
    }
    assert_eq!(reads(fixture), (1, 5));

    open_calendar(ui);
    assert_eq!(calendar_state(ui, &client).load, LoadState::Ready);
    assert!(!calendar_state(ui, &client).calendars[0].visible);
    until(
        ui,
        "ответ периода с новым календарём запустил сверку каталога",
        |_| fixture.warm.catalog_wait.lock().unwrap().is_none(),
    );
    assert_eq!(reads(fixture), (2, 6));
    assert_eq!(calendar_state(ui, &client).load, LoadState::Ready);
    assert!(event_is_absent(ui, &client, Uuid::from_u128(ADDED_EVENT)));
    release.send(()).unwrap();
    until(
        ui,
        "новый календарь и его встреча видны",
        |ui| ui.debug_bounds(added).is_some() && ui.debug_bounds(added_event).is_some(),
    );
    let confirmed = calendar_state(ui, &client);
    assert_eq!(confirmed.load, LoadState::Ready);
    assert_eq!(confirmed.current_date, original.current_date);
    assert_eq!(confirmed.calendars[0], original.calendars[0]);
    assert_eq!(confirmed.calendars[1].id, Uuid::from_u128(ADDED_CALENDAR));
    assert!(confirmed.calendars[1].visible);

    leave_calendar(ui, &client);
    open_calendar(ui);
    let restored = calendar_state(ui, &client);
    assert_eq!(restored.load, LoadState::Ready);
    assert_eq!(restored.calendars, confirmed.calendars);
    assert_eq!(restored.events, confirmed.events);
    assert!(ui.debug_bounds(added_event).is_some());
    ui.run_until_parked();
    assert_eq!(reads(fixture), (2, 6));

    let event_id = Uuid::from_u128(ADDED_EVENT);
    click(ui, added_event);
    until(
        ui,
        "карточка встречи из общего календаря загружена",
        |ui| {
            let state = calendar_state(ui, &client);
            state.selected_event == Some(event_id)
                && state
                    .details
                    .as_ref()
                    .is_some_and(|event| event.id == event_id)
        },
    );
    fixture.warm.added_calendar.store(false, Ordering::SeqCst);
    age_catalog(ui, &client);
    invalidate_calendar(ui, &client);
    until(
        ui,
        "после удаления календаря окно закрыло его карточку",
        |ui| {
            let state = calendar_state(ui, &client);
            state.calendars.len() == 1
                && state.calendars[0] == original.calendars[0]
                && state.selected_event.is_none()
                && state.details.is_none()
                && state.events.iter().all(|event| event.id != event_id)
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Сверяет просроченный каталог при возврате к свежему расписанию.
#[gpui::test]
fn restores_calendar_then_refreshes_only_expired_catalog(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(Fixture {
            warm: RangeResponse {
                added_calendar: AtomicBool::new(true),
                added_calendar_empty: true,
                ..RangeResponse::default()
            },
            ..Fixture::default()
        }),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) = open_window(cx, &runtime, events, account_id);
    let first = calendar_selector(A_CALENDAR);
    let extra = calendar_selector(ADDED_CALENDAR);
    open_calendar(ui);
    until(
        ui,
        "исходный каталог с пустым календарём и пять недель готовы",
        |ui| {
            let state = calendar_state(ui, &client);
            state.load == LoadState::Ready
                && state.events.len() == 5
                && ui.debug_bounds(extra).is_some()
        },
    );
    click(ui, first);
    let original = calendar_state(ui, &client);
    assert_eq!(original.calendars.len(), 2);
    assert!(!original.calendars[0].visible);
    assert_eq!(reads(fixture), (1, 5));
    age_catalog(ui, &client);

    leave_calendar(ui, &client);
    fixture.warm.added_calendar.store(false, Ordering::SeqCst);
    fixture.warm.renamed_calendar.store(true, Ordering::SeqCst);
    let (release, wait) = oneshot::channel();
    *fixture.warm.catalog_wait.lock().unwrap() = Some(wait);
    open_calendar(ui);
    let restored = calendar_state(ui, &client);
    assert_eq!(restored.load, LoadState::Ready);
    assert_eq!(restored.calendars, original.calendars);
    assert_eq!(restored.events, original.events);
    until(
        ui,
        "сервер удерживает сверку каталога",
        |_| fixture.warm.catalog_wait.lock().unwrap().is_none(),
    );
    assert_eq!(reads(fixture), (2, 5));
    release.send(()).unwrap();
    until(
        ui,
        "в каталоге осталось одно переименованное расписание",
        |ui| {
            let state = calendar_state(ui, &client);
            state.calendars.len() == 1 && state.calendars[0].name == "Renamed Calendar"
        },
    );
    let confirmed = calendar_state(ui, &client);
    assert_eq!(confirmed.load, LoadState::Ready);
    assert_eq!(confirmed.calendars[0].id, Uuid::from_u128(A_CALENDAR));
    assert!(!confirmed.calendars[0].visible);
    assert_eq!(confirmed.events, original.events);
    assert_eq!(reads(fixture), (2, 5));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет, что после подтверждённого отзыва календаря его старых встреч нет в Ready.
fn assert_revoked_events_absent(ui: &VisualTestContext, client: &Entity<Client>) {
    let state = calendar_state(ui, client);
    assert_eq!(state.load, LoadState::Ready);
    assert!(
        state
            .events
            .iter()
            .any(|event| event.calendar_id == Uuid::from_u128(A_CALENDAR))
    );
    assert!(
        state
            .events
            .iter()
            .all(|event| event.calendar_id != Uuid::from_u128(ADDED_CALENDAR))
    );
}

/// Повторный доступ не возвращает строки, полученные до отзыва доступа.
#[gpui::test]
fn calendar_regrant_requires_new_range_after_confirmed_revocation(cx: &mut TestAppContext) {
    let week = visible_range(current_local_datetime().date(), CalendarMode::Week);
    let server = Server::serve(Received {
        calendar: Some(Fixture {
            warm: RangeResponse {
                added_calendar: AtomicBool::new(true),
                added_event_range: Some(utc_midnight(week.start)),
                ..RangeResponse::default()
            },
            ..Fixture::default()
        }),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) = open_window(cx, &runtime, events, account_id);
    let shared_id = Uuid::from_u128(ADDED_EVENT);
    let shared_row = event_selector(shared_id);
    open_calendar(ui);
    until(
        ui,
        "два календаря и их исходные события готовы",
        |ui| {
            let state = calendar_state(ui, &client);
            state.load == LoadState::Ready
                && state.calendars.len() == 2
                && state.events.len() == 6
                && ui.debug_bounds(shared_row).is_some()
        },
    );
    assert_eq!(reads(fixture), (1, 5));

    // Смена доступа происходит только через каталог, пока подтверждённый период ещё свежий.
    fixture.warm.added_calendar.store(false, Ordering::SeqCst);
    age_catalog(ui, &client);
    leave_calendar(ui, &client);
    open_calendar(ui);
    until(
        ui,
        "каталог подтвердил отзыв доступа",
        |ui| calendar_state(ui, &client).calendars.len() == 1,
    );
    assert_eq!(reads(fixture), (2, 5));
    assert_revoked_events_absent(ui, &client);

    fixture.warm.added_calendar.store(true, Ordering::SeqCst);
    age_catalog(ui, &client);
    leave_calendar(ui, &client);
    open_calendar(ui);
    assert_revoked_events_absent(ui, &client);
    until(
        ui,
        "в каталоге снова появился календарь с прежним UUID",
        |ui| calendar_state(ui, &client).calendars.len() == 2,
    );
    assert_eq!(reads(fixture), (3, 5));
    assert_revoked_events_absent(ui, &client);

    let (failed_release, failed_wait) = oneshot::channel();
    *fixture.warm.wait.lock().unwrap() = Some(failed_wait);
    *fixture.warm.failure.lock().unwrap() = Some(StatusCode::SERVICE_UNAVAILABLE);
    leave_calendar(ui, &client);
    open_calendar(ui);
    until(
        ui,
        "новый запрос расписания после выдачи доступа удерживается сервером",
        |_| fixture.warm.wait.lock().unwrap().is_none(),
    );
    assert_eq!(reads(fixture), (3, 6));
    assert_revoked_events_absent(ui, &client);
    failed_release.send(()).unwrap();
    until(
        ui,
        "ошибка показала кнопку повтора",
        |ui| ui.debug_bounds("calendar-retry").is_some(),
    );
    assert_revoked_events_absent(ui, &client);
    click(ui, "calendar-retry");
    until(
        ui,
        "запрос нового периода подтвердил событие",
        |ui| !event_is_absent(ui, &client, shared_id),
    );
    assert_eq!(reads(fixture), (3, 7));

    // Второй отзыв проходит с открытым экраном, пока старый ответ ждёт отправки.
    let (late_release, late_wait) = oneshot::channel();
    *fixture.warm.wait.lock().unwrap() = Some(late_wait);
    invalidate_calendar(ui, &client);
    until(
        ui,
        "запрос ещё содержит старый состав календарей",
        |_| fixture.warm.wait.lock().unwrap().is_none(),
    );
    fixture.warm.added_calendar.store(false, Ordering::SeqCst);
    age_catalog(ui, &client);
    invalidate_calendar(ui, &client);
    until(
        ui,
        "повторный отзыв подтверждён до сетевого ответа",
        |ui| calendar_state(ui, &client).calendars.len() == 1,
    );
    assert_eq!(reads(fixture), (4, 8));
    assert_revoked_events_absent(ui, &client);

    fixture.warm.added_calendar.store(true, Ordering::SeqCst);
    age_catalog(ui, &client);
    invalidate_calendar(ui, &client);
    until(
        ui,
        "каталог восстановил доступ до отправки задержанного ответа",
        |ui| calendar_state(ui, &client).calendars.len() == 2,
    );
    assert_eq!(reads(fixture), (5, 8));
    assert_revoked_events_absent(ui, &client);
    late_release.send(()).unwrap();
    let late_primary = Uuid::from_u128(A_EVENT + 7);
    until(
        ui,
        "задержанный ответ применил только разрешённую встречу A",
        |ui| !event_is_absent(ui, &client, late_primary),
    );
    assert_eq!(reads(fixture), (5, 8));
    assert_revoked_events_absent(ui, &client);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Переводит границу локальной даты в UTC тем же адаптером, что и Calendar.
fn utc_midnight(date: chrono::NaiveDate) -> DateTime<chrono::FixedOffset> {
    let midnight = date.and_hms_opt(0, 0, 0).unwrap();
    let utc = local_datetime_to_utc(midnight).expect("локальная граница периода");
    DateTime::parse_from_rfc3339(utc.as_str()).unwrap()
}

/// Сверяет один устаревший период, оставляет строки при 503 и очищает их при 403.
#[gpui::test]
fn reconciles_stale_calendar_and_drops_ranges_on_forbidden(cx: &mut TestAppContext) {
    let week = visible_range(current_local_datetime().date(), CalendarMode::Week);
    let boundary = utc_midnight(week.end_exclusive);
    let server = Server::serve(Received {
        calendar: Some(Fixture {
            warm: RangeResponse {
                crossing: Some(boundary),
                ..RangeResponse::default()
            },
            ..Fixture::default()
        }),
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
        "неделя и все соседи готовы",
        |ui| fixture.completed_ranges(USER) == 5 && calendar_state(ui, &client).events.len() == 6,
    );
    let original = calendar_state(ui, &client);
    let original_event = visible_event_id(&original);
    let row = event_selector(original_event);
    assert!(ui.debug_bounds(row).is_some());

    leave_calendar(ui, &client);
    for _ in 0..3 {
        invalidate_calendar(ui, &client);
    }
    assert_eq!(reads(fixture), (1, 5));
    let (release, wait) = oneshot::channel();
    *fixture.warm.wait.lock().unwrap() = Some(wait);
    *fixture.warm.failure.lock().unwrap() = Some(StatusCode::SERVICE_UNAVAILABLE);
    open_calendar(ui);
    assert!(ui.debug_bounds(row).is_some());
    until(
        ui,
        "один GET видимого диапазона дошёл до сетевого барьера",
        |_| fixture.warm.wait.lock().unwrap().is_none(),
    );
    assert!(ui.debug_bounds(row).is_some());
    assert_eq!(calendar_state(ui, &client).load, LoadState::Ready);
    assert_eq!(reads(fixture), (1, 6));
    let requests = fixture.requests.lock().unwrap();
    assert!(requests[..5].contains(&requests[5]));
    let (owner, start, end) = &requests[5];
    assert_eq!(owner, USER);
    let visible = visible_range(original.current_date, original.mode);
    assert_eq!(
        DateTime::parse_from_rfc3339(start).unwrap(),
        utc_midnight(visible.start)
    );
    assert_eq!(
        DateTime::parse_from_rfc3339(end).unwrap(),
        utc_midnight(visible.end_exclusive)
    );
    drop(requests);
    release.send(()).unwrap();
    until(
        ui,
        "после ответа 503 видна кнопка повтора",
        |ui| ui.debug_bounds("calendar-retry").is_some(),
    );
    assert!(ui.debug_bounds(row).is_some());

    fixture.warm.event_removed.store(true, Ordering::SeqCst);
    click(ui, "calendar-retry");
    until(
        ui,
        "пустой ответ повтора удалил прежнюю строку",
        |ui| {
            fixture.completed_ranges(USER) == 7
                && event_is_absent(ui, &client, original_event)
                && calendar_state(ui, &client).load == LoadState::Ready
        },
    );
    assert_eq!(reads(fixture), (1, 7));
    assert!(
        calendar_state(ui, &client)
            .events
            .iter()
            .all(|event| event.id != Uuid::from_u128(A_EVENT + 90)),
        "соседняя сохранённая неделя не должна вернуть удалённое событие видимого периода"
    );

    leave_calendar(ui, &client);
    invalidate_calendar(ui, &client);
    *fixture.warm.failure.lock().unwrap() = Some(StatusCode::FORBIDDEN);
    open_calendar(ui);
    until(
        ui,
        "отказ в доступе убрал сохранённые события",
        |ui| {
            let state = calendar_state(ui, &client);
            matches!(state.load, LoadState::Error(_))
                && state.events.is_empty()
                && state.calendars.is_empty()
        },
    );
    assert_eq!(reads(fixture), (1, 8));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// После A → B → A каждый выбор загружает свой календарь, даже при позднем ответе A.
#[gpui::test]
fn calendar_switch_drops_snapshot_and_pending_refresh(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(Fixture::default()),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let a_id = a.context.account_id.clone();
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let b_id = b.context.account_id.clone();
    let (runtime, events) = start_with_two_accounts(profile.path(), a, b);
    let (client, ui) = open_window(cx, &runtime, events, a_id.clone());
    until(ui, "оба входа подключились", |_| {
        server.state.ready.load(Ordering::SeqCst) >= 2
    });
    open_calendar(ui);
    until(ui, "Calendar A готов", |ui| {
        fixture.completed_ranges(USER) == 5 && calendar_state(ui, &client).events.len() == 5
    });
    let old_event = visible_event_id(&calendar_state(ui, &client));
    leave_calendar(ui, &client);
    invalidate_calendar(ui, &client);
    let (release, wait) = oneshot::channel();
    *fixture.warm.wait.lock().unwrap() = Some(wait);
    open_calendar(ui);
    assert!(ui.debug_bounds(event_selector(old_event)).is_some());
    until(
        ui,
        "сверка A удерживается сервером",
        |_| fixture.warm.wait.lock().unwrap().is_none(),
    );

    click_account(&client, ui, &b_id);
    open_calendar(ui);
    assert!(event_is_absent(ui, &client, old_event));
    until(ui, "Calendar B готов", |ui| {
        fixture.completed_ranges(PEER) == 5 && calendar_state(ui, &client).events.len() == 5
    });
    assert!(
        calendar_state(ui, &client)
            .calendars
            .iter()
            .all(|source| source.id == Uuid::from_u128(B_CALENDAR))
    );

    click_account(&client, ui, &a_id);
    open_calendar(ui);
    assert!(event_is_absent(ui, &client, old_event));
    let _ = release.send(());
    until(
        ui,
        "возврат к A прочитал новый каталог и пять диапазонов",
        |ui| {
            reads(fixture) == (2, 11)
                && calendar_state(ui, &client).load == LoadState::Ready
                && calendar_state(ui, &client).events.len() == 5
        },
    );
    assert_eq!(fixture.catalog_b.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.ranges_b.load(Ordering::SeqCst), 5);
    assert!(
        calendar_state(ui, &client)
            .events
            .iter()
            .all(|event| { event.id.as_u128() >= A_EVENT + 6 && event.id.as_u128() < B_EVENT })
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Отвечает на начало и подтверждение повторного входа с тем же владельцем.
struct ReloginIam;

impl IamClient for ReloginIam {
    /// Возвращает уже нормализованный локальный адрес.
    fn normalize_server(&self, server: &str) -> Result<String, IamError> {
        Ok(server.to_owned())
    }

    /// Выдаёт фиктивный токен, известный серверу теста.
    fn login(&self, _: &str, _: &str, _: &str, _: Option<&str>) -> Result<IamToken, IamError> {
        let mut token = LocalIam.refresh("", "local-refresh")?;
        token.refresh_token = Some("local-refresh".into());
        Ok(token)
    }

    /// Возвращает тот же проект, который был у сохранённого входа.
    fn projects(&self, _: &str, _: &str) -> Result<Vec<IamProject>, IamError> {
        Ok(vec![IamProject {
            id: PROJECT.into(),
            name: "Workspace".into(),
            organization_id: Some(ORGANIZATION.into()),
        }])
    }

    /// Подтверждает проект и выдаёт новый токен того же владельца.
    fn select_project(&self, _: &str, _: &str, project: &str) -> Result<IamToken, IamError> {
        assert_eq!(project, PROJECT);
        self.login("", "", "", None)
    }

    /// Восстанавливает первый вход профиля по синтетическому токену.
    fn refresh(&self, server: &str, refresh: &str) -> Result<IamToken, IamError> {
        LocalIam.refresh(server, refresh)
    }
}

/// Повторный вход того же аккаунта после выхода из Mail открывает Calendar с холодного пути.
#[gpui::test]
fn calendar_relogin_discards_snapshot_for_previous_generation(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(Fixture::default()),
        mail: Some(mail::Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let ca = CertificateDer::from_pem_slice(include_bytes!(
        "../../../../../../../tests/fixtures/tls/ca.pem"
    ))
    .unwrap();
    let (runtime, events) = RuntimeClient::start_for_test(
        profile.path().to_path_buf(),
        account,
        Arc::new(ReloginIam),
        Arc::new(CalendarSecrets),
        ca.to_vec(),
    )
    .unwrap();
    let (client, ui) = open_window(cx, &runtime, events, account_id);
    open_calendar(ui);
    until(
        ui,
        "старый вход загрузил расписание",
        |ui| fixture.completed_ranges(USER) == 5 && calendar_state(ui, &client).events.len() == 5,
    );
    let old_event = visible_event_id(&calendar_state(ui, &client));
    leave_calendar(ui, &client);
    let old = ui.read(|app| client.read(app).shell.selected().unwrap().clone());
    let previous = old.clone();
    let logout = futures::executor::block_on(runtime.request(move |services| async move {
        services
            .auth
            .logout_generation(&previous.owner, previous.generation)
    }));
    assert_eq!(logout, Ok(Ok(())));
    until(ui, "окно обработало выход", |ui| {
        ui.read(|app| client.read(app).shell.selected().is_none())
    });

    let attempt = futures::executor::block_on(runtime.begin_login(
        server.address.clone(),
        USER.into(),
        "loopback-only".into(),
        None,
    ))
    .unwrap();
    let owner =
        futures::executor::block_on(runtime.complete_login(attempt.id(), PROJECT.into())).unwrap();
    assert_eq!(owner, old.owner);
    until(
        ui,
        "новое поколение входа готово",
        |ui| {
            ui.read(|app| {
                client.read(app).shell.selected().is_some_and(|session| {
                    session.owner == old.owner && session.generation != old.generation
                })
            })
        },
    );

    open_calendar(ui);
    assert!(event_is_absent(ui, &client, old_event));
    until(
        ui,
        "Calendar повторно прочитал каталог и диапазоны",
        |ui| {
            reads(fixture) == (2, 10)
                && calendar_state(ui, &client).load == LoadState::Ready
                && calendar_state(ui, &client).events.len() == 5
        },
    );
    assert!(
        calendar_state(ui, &client)
            .events
            .iter()
            .all(|event| event.id.as_u128() >= A_EVENT + 5)
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Возвращает готовую неделю, даже если соседний диапазон ещё не успел загрузиться.
#[gpui::test]
fn restores_calendar_week_without_restarting_cancelled_neighbor(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        calendar: Some(Fixture::default()),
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
        "пять исходных недель готовы",
        |ui| {
            let state = calendar_state(ui, &client);
            state.load == LoadState::Ready && state.events.len() == 5
        },
    );
    let (release, wait) = oneshot::channel();
    *fixture.warm.wait.lock().unwrap() = Some(wait);
    click(ui, "calendar-next");
    until(
        ui,
        "сервер удерживает новую крайнюю неделю",
        |_| fixture.warm.wait.lock().unwrap().is_none(),
    );
    let before = calendar_state(ui, &client);
    let row = event_selector(visible_event_id(&before));
    assert_eq!(before.load, LoadState::Ready);
    assert_eq!(reads(fixture), (1, 6));
    assert_eq!(fixture.completed_ranges(USER), 5);
    leave_calendar(ui, &client);
    open_calendar(ui);
    let after = calendar_state(ui, &client);
    assert_eq!(after.load, LoadState::Ready);
    assert_eq!(after.current_date, before.current_date);
    assert_eq!(after.events, before.events);
    assert!(ui.debug_bounds(row).is_some());
    let _ = release.send(());
    ui.run_until_parked();
    assert_eq!(reads(fixture), (1, 6));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
