//! Проверяет штатный Calendar раздел через GPUI, Core и локальный HTTPS.
//! Управляемый сервер привязывает каталоги и ответы периода к текущему аккаунту.

mod caldav;
mod create;
mod warm_restore;

use std::collections::{HashMap, HashSet};

use crate::gpui_client::calendar::LoadState;
use chrono::{DateTime, Duration, SecondsFormat};
use gpui::{
    BackgroundExecutor, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, point,
    px, size,
};
use http_body_util::Full;
use hyper::{Method, Request, Response, StatusCode, body::Bytes};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;
use workspace_core::auth::{SecretStore, StoreError};

use super::*;

const CALENDARS: &str = "/api/workspace/v1/calendar/calendars/";
const EVENTS: &str = "/api/workspace/v1/calendar/events/";
const A_CALENDAR: u128 = 4_100;
const B_CALENDAR: u128 = 4_200;
const A_EVENT: u128 = 5_100;
const B_EVENT: u128 = 5_200;

const ADDED_CALENDAR: u128 = 4_400;
const ADDED_EVENT: u128 = 5_180;

/// Удерживает один ответ A, пока тест не сменит аккаунт или не отзовёт вход.
struct Delayed {
    wait: Mutex<Option<oneshot::Receiver<()>>>, // Разрешение вернуть ответ старого календаря.
    requested: AtomicBool,                      // Сервер принял период A.
    returned: AtomicBool,                       // Сервер завершил ответ, если запрос не отменили.
    cancelled: AtomicBool,                      // HTTP-запрос закрыли до формирования ответа.
}

/// Отмечает отмену HTTP-обработчика, если клиент закрыл его во время ожидания.
struct DelayedRequest<'a> {
    delayed: &'a Delayed,
    finished: bool,
}

impl Drop for DelayedRequest<'_> {
    /// Записывает факт отмены для loopback-проверки ухода из активного буфера.
    fn drop(&mut self) {
        if !self.finished {
            self.delayed.cancelled.store(true, Ordering::SeqCst);
        }
    }
}

/// Хранит счётчики запросов календаря и последнюю выдачу для карточки.
#[derive(Default)]
pub(super) struct Fixture {
    catalog_a: AtomicUsize,    // Чтение списка календарей аккаунта A.
    catalog_b: AtomicUsize,    // Чтение списка календарей аккаунта B.
    ranges_a: AtomicUsize,     // Запросы периода аккаунта A.
    ranges_b: AtomicUsize,     // Запросы периода аккаунта B.
    completed_a: AtomicUsize,  // Полностью сформированные ответы периодов аккаунта A.
    completed_b: AtomicUsize,  // Полностью сформированные ответы периодов аккаунта B.
    return_empty: bool,        // Возвращает пустой ответ, чтобы проверить готовность без событий.
    details_a: AtomicUsize,    // Запросы карточки события A.
    details_b: AtomicUsize,    // Запросы карточки события B.
    caldav_reads: AtomicUsize, // Чтения подключений CalDAV, отдельно от почтовых ящиков.
    requests: Mutex<Vec<(String, String, String)>>, // Владелец и UTC границы каждого периода.
    last_event: Mutex<HashMap<(String, Uuid), Value>>, // События для чтения карточек по UUID.
    delayed: Option<Delayed>,  // Необязательный ответ A, который ждёт управления теста.
    warm: warm_restore::RangeResponse, // Управляемый ответ при возврате из другого раздела.
    create: create::Fixture,   // Управляемая запись личного события.
    caldav: Option<caldav::Fixture>, // Подключения и управляемый импорт для сценариев CalDAV.
}

impl Fixture {
    /// Создаёт серверную задержку и сигнал для её завершения.
    pub(super) fn delayed() -> (Self, oneshot::Sender<()>) {
        let (release, wait) = oneshot::channel();
        (
            Self {
                delayed: Some(Delayed {
                    wait: Mutex::new(Some(wait)),
                    requested: AtomicBool::new(false),
                    returned: AtomicBool::new(false),
                    cancelled: AtomicBool::new(false),
                }),
                ..Self::default()
            },
            release,
        )
    }

    /// Возвращает число ответов, которые сервер успел сформировать.
    pub(super) fn completed_ranges(&self, owner: &str) -> usize {
        if owner == USER {
            self.completed_a.load(Ordering::SeqCst)
        } else {
            self.completed_b.load(Ordering::SeqCst)
        }
    }

    /// Возвращает true, когда клиент закрыл ожидающий HTTP-запрос.
    pub(super) fn a_request_was_cancelled(&self) -> bool {
        self.delayed
            .as_ref()
            .is_some_and(|delay| delay.cancelled.load(Ordering::SeqCst))
    }

    /// Создаёт фикстуру, которая успешно отвечает пустым списком событий.
    pub(super) fn empty() -> Self {
        Self {
            return_empty: true,
            ..Self::default()
        }
    }

    /// Дожидается периода A, прежде чем тест переключит или завершит вход.
    pub(super) fn a_request_is_waiting(&self) -> bool {
        self.delayed
            .as_ref()
            .is_some_and(|delay| delay.requested.load(Ordering::SeqCst))
    }

    /// Возвращает true после завершения задержанного ответа A.
    pub(super) fn late_a_was_returned(&self) -> bool {
        self.delayed
            .as_ref()
            .is_some_and(|delay| delay.returned.load(Ordering::SeqCst))
    }

    /// Отвечает на календарный HTTP запрос только данными владельца токена.
    pub(super) async fn respond(
        &self,
        request: Request<Incoming>,
        owner: &str,
    ) -> Response<Full<Bytes>> {
        let path = request.uri().path();
        if path.starts_with(caldav::ACCOUNTS) {
            if request.method() == Method::GET {
                self.caldav_reads.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(caldav) = &self.caldav {
                return caldav.respond(request, owner).await;
            }
            assert_eq!(request.method(), Method::GET);
            assert_eq!(path, caldav::ACCOUNTS);
            assert_eq!(query_value(&request, "provider"), Some("caldav"));
            return json_response(StatusCode::OK, json!([]));
        }
        if request.method() == Method::POST && path == EVENTS {
            return self.create.post(request, owner).await;
        }
        assert_eq!(request.method(), Method::GET);
        if path == CALENDARS {
            let (id, count) = if owner == USER {
                (A_CALENDAR, &self.catalog_a)
            } else {
                assert_eq!(owner, PEER);
                (B_CALENDAR, &self.catalog_b)
            };
            count.fetch_add(1, Ordering::SeqCst);
            if owner == USER {
                let wait = self.warm.catalog_wait.lock().unwrap().take();
                if let Some(wait) = wait {
                    let _ = wait.await;
                }
            }
            let name = if owner == USER && self.warm.renamed_calendar.load(Ordering::SeqCst) {
                "Renamed Calendar"
            } else {
                "Workspace"
            };
            let mut rows = vec![json!({
                "uuid": Uuid::from_u128(id), "name": name, "primary": true,
                "read_only": false, "project_id": PROJECT,
            })];
            if owner == USER && self.warm.added_calendar.load(Ordering::SeqCst) {
                rows.push(json!({
                    "uuid": Uuid::from_u128(ADDED_CALENDAR), "name": "Shared Calendar",
                    "primary": false, "read_only": true, "project_id": PROJECT,
                }));
            }
            if let Some(connection) = self.imported_connection(owner) {
                rows.push(json!({
                    "uuid": Uuid::from_u128(caldav::CALENDAR), "name": "Imported Calendar",
                    "primary": false, "read_only": true, "project_id": PROJECT,
                    "external_account_uuid": connection,
                }));
            }
            return json_response(StatusCode::OK, json!(rows));
        }
        if let Some(id) = path.strip_prefix(CALENDARS) {
            let id = Uuid::parse_str(id).expect("calendar UUID");
            let personal = Uuid::from_u128(if owner == USER {
                A_CALENDAR
            } else {
                B_CALENDAR
            });
            return if id == personal {
                json_response(
                    StatusCode::OK,
                    json!({
                        "uuid": id, "name": "Workspace", "primary": true,
                        "read_only": false, "project_id": PROJECT,
                    }),
                )
            } else {
                json_response(StatusCode::NOT_FOUND, json!({"type": "RecordNotFound"}))
            };
        }
        if path == EVENTS {
            return self.events(&request, owner).await;
        }
        assert!(
            path.starts_with(EVENTS),
            "Unexpected Calendar route: {path}"
        );
        let id = path[EVENTS.len()..].parse::<Uuid>().expect("event UUID");
        if let Some(created) = self.create.detail(owner, id) {
            return json_response(StatusCode::OK, created);
        }
        let (expected, counter) = if owner == USER {
            (
                (A_EVENT..A_EVENT + 100)
                    .map(Uuid::from_u128)
                    .collect::<Vec<_>>(),
                &self.details_a,
            )
        } else {
            assert_eq!(owner, PEER);
            (
                (B_EVENT..B_EVENT + 100)
                    .map(Uuid::from_u128)
                    .collect::<Vec<_>>(),
                &self.details_b,
            )
        };
        counter.fetch_add(1, Ordering::SeqCst);
        if !expected.contains(&id) {
            return json_response(StatusCode::NOT_FOUND, json!({"type":"RecordNotFound"}));
        }
        let row = self
            .last_event
            .lock()
            .unwrap()
            .get(&(owner.to_owned(), id))
            .cloned()
            .expect("A period must be read before the event details");
        json_response(StatusCode::OK, row)
    }

    /// Проверяет half-open границы из REST запроса и отдаёт синтетическое событие внутри них.
    async fn events(&self, request: &Request<Incoming>, owner: &str) -> Response<Full<Bytes>> {
        let from = query_decoded(request, "ends_after").expect("start of range");
        let to = query_decoded(request, "starts_before").expect("end of range");
        assert_eq!(query_value(request, "page_limit"), Some("100"));
        let from_time = DateTime::parse_from_rfc3339(&from).expect("UTC range start");
        let to_time = DateTime::parse_from_rfc3339(&to).expect("UTC range end");
        assert!(from_time < to_time);
        self.requests
            .lock()
            .unwrap()
            .push((owner.to_owned(), from.clone(), to));
        let request_number = if owner == USER {
            let request_number = self.ranges_a.fetch_add(1, Ordering::SeqCst);
            if let Some(delayed) = &self.delayed {
                let wait = delayed.wait.lock().unwrap().take();
                if let Some(wait) = wait {
                    delayed.requested.store(true, Ordering::SeqCst);
                    let mut request = DelayedRequest {
                        delayed,
                        finished: false,
                    };
                    let _ = wait.await;
                    delayed.returned.store(true, Ordering::SeqCst);
                    request.finished = true;
                }
            }
            request_number
        } else {
            assert_eq!(owner, PEER);
            self.ranges_b.fetch_add(1, Ordering::SeqCst)
        };
        // Состав ответа фиксируется до барьера: сервер мог прочитать старый состав календарей.
        let added_calendar = owner == USER
            && self.warm.added_calendar.load(Ordering::SeqCst)
            && !self.warm.added_calendar_empty
            && self
                .warm
                .added_event_range
                .is_none_or(|start| from_time == start);
        let event_removed = if owner == USER {
            let failure = self.warm.failure.lock().unwrap().take();
            let wait = self.warm.wait.lock().unwrap().take();
            if let Some(wait) = wait {
                let _ = wait.await;
            }
            if let Some(failure) = failure {
                self.completed_a.fetch_add(1, Ordering::SeqCst);
                return json_response(failure, Value::Null);
            }
            self.warm.event_removed.load(Ordering::SeqCst)
        } else {
            false
        };
        let created = self.create.range_snapshot(owner, from_time, to_time).await;
        if self.return_empty || event_removed {
            if owner == USER {
                self.completed_a.fetch_add(1, Ordering::SeqCst);
            } else {
                self.completed_b.fetch_add(1, Ordering::SeqCst);
            }
            return json_response(
                StatusCode::OK,
                json!(created.into_iter().collect::<Vec<_>>()),
            );
        }
        let (calendar_id, event_id) = if owner == USER {
            (A_CALENDAR, A_EVENT + request_number as u128)
        } else {
            (B_CALENDAR, B_EVENT + request_number as u128)
        };
        let start = from_time + Duration::hours(12);
        let end = start + Duration::hours(1);
        let row = event_row(calendar_id, event_id, &start, &end, owner);
        self.last_event
            .lock()
            .unwrap()
            .insert((owner.to_owned(), Uuid::from_u128(event_id)), row.clone());
        if owner == USER {
            self.completed_a.fetch_add(1, Ordering::SeqCst);
        } else {
            self.completed_b.fetch_add(1, Ordering::SeqCst);
        }
        let mut rows = vec![row];
        rows.extend(created);
        if owner == USER
            && let Some(boundary) = self.warm.crossing
            && let Some(crossing) = warm_restore::crossing_event(boundary, from_time, to_time)
        {
            rows.push(crossing);
        }
        if added_calendar {
            let added = event_row(ADDED_CALENDAR, ADDED_EVENT, &start, &end, owner);
            self.last_event.lock().unwrap().insert(
                (owner.to_owned(), Uuid::from_u128(ADDED_EVENT)),
                added.clone(),
            );
            rows.push(added);
        }
        if self.imported_connection(owner).is_some() {
            rows.push(event_row(
                caldav::CALENDAR,
                caldav::EVENT + request_number as u128,
                &(start + Duration::hours(2)),
                &(end + Duration::hours(2)),
                owner,
            ));
        }
        json_response(StatusCode::OK, json!(rows))
    }

    /// Показывает импорт только после первого обновления внешнего подключения A.
    fn imported_connection(&self, owner: &str) -> Option<Uuid> {
        self.caldav
            .as_ref()
            .and_then(|fixture| fixture.imported(owner))
    }
}

/// Направляет чтение календаря и операции CalDAV в одну локальную фикстуру.
pub(super) fn handles(request: &Request<Incoming>) -> bool {
    let path = request.uri().path();
    path.starts_with(CALENDARS)
        || path.starts_with(EVENTS)
        || (path.starts_with(caldav::ACCOUNTS)
            // Без фильтра Mail читает список своих ящиков по тому же адресу.
            && (path != caldav::ACCOUNTS
                || request.method() != Method::GET
                || query_value(request, "provider") == Some("caldav")))
}

/// Создаёт DTO встречи с текущими границами синтетического периода.
fn event_row(
    calendar_id: u128,
    event_id: u128,
    starts_at: &DateTime<chrono::FixedOffset>,
    ends_at: &DateTime<chrono::FixedOffset>,
    owner: &str,
) -> Value {
    json!({
        "uuid": Uuid::from_u128(event_id), "calendar_uuid": Uuid::from_u128(calendar_id),
        "project_id": PROJECT,
        "payload": {
            "kind": "event", "title": format!("Meeting {owner}"),
            "starts_at": starts_at.to_rfc3339_opts(SecondsFormat::Micros, true),
            "ends_at": ends_at.to_rfc3339_opts(SecondsFormat::Micros, true),
            "description": "Loopback event", "location": "Fixture room"
        }
    })
}

/// Декодирует percent-encoded значение query параметра.
fn query_decoded(request: &Request<Incoming>, name: &str) -> Option<String> {
    let value = query_value(request, name)?;
    let mut output = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            output.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else if bytes[index] == b'+' {
            output.push(b' ');
            index += 1;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}

/// Открывает Calendar и ждёт синтетическое событие первой активной сессии.
#[gpui::test]
fn calendar_reads_period_and_event_details_from_the_workspace_route(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        calendar: Some(Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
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
    until(
        ui,
        "синтетический каталог загрузился",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "события пяти недель загружены",
        |ui| {
            fixture.completed_ranges(USER) >= 5
                && ui.read(|app| {
                    client
                        .read(app)
                        .calendar
                        .as_ref()
                        .is_some_and(|page| page.read(app).tested_state().events.len() == 5)
                })
        },
    );
    assert_eq!(fixture.catalog_a.load(Ordering::SeqCst), 1);
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            5,
            "текущий интервал и четыре соседние недели"
        );
        let mut ranges: Vec<_> = requests
            .iter()
            .map(|(_, from, to)| {
                (
                    DateTime::parse_from_rfc3339(from).unwrap(),
                    DateTime::parse_from_rfc3339(to).unwrap(),
                )
            })
            .collect();
        ranges.sort_by_key(|range| range.0);
        for pair in ranges.windows(2) {
            assert_eq!(
                pair[0].1, pair[1].0,
                "недельные границы смежны и не пересекаются"
            );
        }
        let ids: HashSet<_> = fixture
            .last_event
            .lock()
            .unwrap()
            .keys()
            .filter(|(owner, _)| owner == USER)
            .map(|(_, id)| *id)
            .collect();
        assert_eq!(ids.len(), 5, "каждый интервал возвращает независимый UUID");
    }
    let initial_date = ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .current_date
    });
    swipe_calendar_week(ui, -1200., &clock);
    until(
        ui,
        "свайп открыл следующую неделю",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .calendar
                    .as_ref()
                    .unwrap()
                    .read(app)
                    .tested_state()
                    .current_date
            }) > initial_date
        },
    );
    until(
        ui,
        "новая граница буфера запрошена по HTTPS",
        |_| fixture.completed_ranges(USER) >= 6,
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert_ne!(requests[0].1, requests[1].1);
    drop(requests);

    until(
        ui,
        "событие нового периода показано",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .calendar
                    .as_ref()
                    .is_some_and(|page| !page.read(app).tested_state().events.is_empty())
            })
        },
    );
    let active_date = ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .current_date
    });
    click(ui, "calendar-prev");
    until(
        ui,
        "возврат к закэшированной неделе",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .calendar
                    .as_ref()
                    .unwrap()
                    .read(app)
                    .tested_state()
                    .current_date
            }) != active_date
        },
    );
    assert_eq!(
        fixture.completed_ranges(USER),
        6,
        "возврат использует уже загруженный диапазон"
    );
    let reverted_date = ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .current_date
    });
    swipe_calendar_week(ui, -1200., &clock);
    until(
        ui,
        "свайп вернул центральную неделю",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .calendar
                    .as_ref()
                    .unwrap()
                    .read(app)
                    .tested_state()
                    .current_date
            }) > reverted_date
        },
    );
    let event_id = ui.read(|app| {
        let state = client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state();
        let visible = crate::gpui_client::calendar::visible_range(state.current_date, state.mode);
        state
            .events
            .iter()
            .find(|event| {
                event.starts_at.date() >= visible.start
                    && event.starts_at.date() < visible.end_exclusive
            })
            .expect("событие центральной недели")
            .id
    });
    let event_selector: &'static str =
        Box::leak(format!("calendar-event-{event_id}").into_boxed_str());
    until(
        ui,
        "событие буфера доступно для открытия",
        |ui| ui.debug_bounds(&event_selector).is_some(),
    );
    click(ui, event_selector);
    until(
        ui,
        "карточка события загружена по UUID",
        |ui| {
            fixture.details_a.load(Ordering::SeqCst) == 1
                && ui.read(|app| {
                    client.read(app).calendar.as_ref().is_some_and(|page| {
                        page.read(app)
                            .tested_state()
                            .details
                            .as_ref()
                            .is_some_and(|event| event.id == event_id)
                    })
                })
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Возвращает период B и отбрасывает удержанный ответ A после переключения аккаунта.
#[gpui::test]
fn calendar_drops_late_period_after_switching_from_a_to_b(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (fixture, release) = Fixture::delayed();
    let server = Server::serve(Received {
        calendar: Some(fixture),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let (runtime, events) = start_with_two_accounts(profile.path(), a, b);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(account_id_for(&server, USER)),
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
        "оба тестовых аккаунта готовы",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "сервер удерживает ответ периода A",
        |_| fixture.a_request_is_waiting(),
    );
    let b_id = account_id_for(&server, PEER);
    click_account(&client, ui, &b_id);
    // Переключатель штатно возвращает пользователя в чаты; снова открываем календарь.
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "B загрузил периоды ±2 недели",
        |ui| {
            fixture.completed_ranges(PEER) >= 5
                && ui.read(|app| {
                    client
                        .read(app)
                        .calendar
                        .as_ref()
                        .is_some_and(|page| !page.read(app).tested_state().events.is_empty())
                })
        },
    );
    let b_event_id = ui.read(|app| {
        let state = client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state();
        let visible = crate::gpui_client::calendar::visible_range(state.current_date, state.mode);
        state
            .events
            .iter()
            .find(|event| {
                event.starts_at.date() >= visible.start
                    && event.starts_at.date() < visible.end_exclusive
            })
            .expect("событие центральной недели B")
            .id
    });
    let b_event: &'static str = Box::leak(format!("calendar-event-{b_event_id}").into_boxed_str());
    until(
        ui,
        "событие B появилось в календаре",
        |ui| ui.debug_bounds(b_event).is_some(),
    );
    if release.send(()).is_ok() {
        until(
            ui,
            "сервер завершил ответ периода A",
            |_| fixture.late_a_was_returned(),
        );
    }
    assert!(ui.read(
        |app| client.read(app).calendar.as_ref().is_some_and(|page| {
            page.read(app)
                .tested_state()
                .events
                .iter()
                .all(|event| !(A_EVENT..A_EVENT + 100).any(|id| event.id == Uuid::from_u128(id)))
        })
    ));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Отвязывает задержанный запрос от окна после выхода из его поколения.
#[gpui::test]
fn calendar_drops_late_period_after_logout(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (fixture, release) = Fixture::delayed();
    let server = Server::serve(Received {
        calendar: Some(fixture),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let account_id = a.context.account_id.clone();
    let (runtime, events) = start_calendar_runtime(profile.path(), a);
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
    until(
        ui,
        "синтетический каталог загружен",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, "workspace-top-bar-calendar");
    let a_event_selector: &'static str =
        Box::leak(format!("calendar-event-{}", Uuid::from_u128(A_EVENT)).into_boxed_str());
    until(
        ui,
        "сервер удерживает ответ периода A",
        |_| fixture.a_request_is_waiting(),
    );
    let session = ui.read(|app| client.read(app).shell.selected().unwrap().clone());
    let logout = futures::executor::block_on(runtime.request(move |services| async move {
        services
            .auth
            .logout_generation(&session.owner, session.generation)
    }));
    assert_eq!(logout, Ok(Ok(())));
    if release.send(()).is_ok() {
        until(
            ui,
            "сервер завершил ответ периода A",
            |_| fixture.late_a_was_returned(),
        );
    }
    until(
        ui,
        "окно обработало выход и удалило календарь A",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                client.shell.selected().is_none() && client.calendar.is_none()
            }) && ui.debug_bounds(a_event_selector).is_none()
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Отменяет только тот HTTP-запрос, чья неделя вышла за пределы активного буфера.
#[gpui::test]
fn calendar_cancels_ranges_after_they_leave_the_week_buffer(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (fixture, release) = Fixture::delayed();
    let server = Server::serve(Received {
        calendar: Some(fixture),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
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
    until(
        ui,
        "синтетический каталог загружен",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "один запрос соседней недели удерживается сервером",
        |_| fixture.a_request_is_waiting(),
    );

    let mut previous = ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .current_date
    });
    for _ in 0..5 {
        click(ui, "calendar-next");
        until(
            ui,
            "календарь перешёл на следующую неделю",
            |ui| {
                ui.read(|app| {
                    client
                        .read(app)
                        .calendar
                        .as_ref()
                        .unwrap()
                        .read(app)
                        .tested_state()
                        .current_date
                }) > previous
            },
        );
        previous = ui.read(|app| {
            client
                .read(app)
                .calendar
                .as_ref()
                .unwrap()
                .read(app)
                .tested_state()
                .current_date
        });
    }
    until(
        ui,
        "запрос покинутой недели отменён",
        |_| fixture.a_request_was_cancelled(),
    );
    let _ = release.send(());
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Считает пустой ответ загруженным и повторно использует его после обратного свайпа.
#[gpui::test]
fn calendar_reuses_successful_empty_week_ranges(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        calendar: Some(Fixture::empty()),
        ..Received::default()
    });
    let fixture = server.state.calendar.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    let account_id = account.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), account);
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
    until(
        ui,
        "синтетический каталог загружен",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, "workspace-top-bar-calendar");
    until(
        ui,
        "пять пустых диапазонов загружены",
        |ui| {
            fixture.completed_ranges(USER) >= 5
                && ui.read(|app| {
                    client.read(app).calendar.as_ref().is_some_and(|page| {
                        let state = page.read(app).tested_state();
                        state.load == LoadState::Ready && state.events.is_empty()
                    })
                })
        },
    );
    let initial_date = ui.read(|app| {
        client
            .read(app)
            .calendar
            .as_ref()
            .unwrap()
            .read(app)
            .tested_state()
            .current_date
    });
    click(ui, "calendar-next");
    until(
        ui,
        "пустая соседняя неделя готова",
        |ui| {
            fixture.completed_ranges(USER) >= 6
                && ui.read(|app| {
                    client.read(app).calendar.as_ref().is_some_and(|page| {
                        let state = page.read(app).tested_state();
                        state.load == LoadState::Ready && state.events.is_empty()
                    })
                })
        },
    );
    click(ui, "calendar-prev");
    until(
        ui,
        "возврат к пустому кэшу без повторного запроса",
        |ui| {
            ui.read(|app| {
                client.read(app).calendar.as_ref().is_some_and(|page| {
                    let state = page.read(app).tested_state();
                    state.current_date == initial_date
                        && state.load == LoadState::Ready
                        && state.events.is_empty()
                })
            })
        },
    );
    assert_eq!(fixture.completed_ranges(USER), 6);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Подаёт горизонтальный жест в центральную неделю, пока страница обрабатывает swipe.
fn swipe_calendar_week(ui: &mut VisualTestContext, delta_x: f32, clock: &BackgroundExecutor) {
    let position = ui
        .debug_bounds("calendar-week-body-viewport")
        .expect("горизонтальная область недельного расписания")
        .center();
    ui.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(delta_x), px(0.))),
        ..Default::default()
    });
    ui.run_until_parked();
    clock.advance_clock(std::time::Duration::from_millis(180));
    ui.run_until_parked();
}

/// Сохраняет B в профиле, затем запускает тестовый Runtime с A как выбранным аккаунтом.
fn start_with_two_accounts(
    profile: &std::path::Path,
    a: AccountRecord,
    b: AccountRecord,
) -> (RuntimeClient, RuntimeEvents) {
    JsonAccountStore::open(profile).unwrap().save(&b).unwrap();
    start_runtime(profile, a)
}

/// Разрешает секрет тестового входа отозвать аккаунт без обращения к системному Keychain.
struct CalendarSecrets;

impl SecretStore for CalendarSecrets {
    /// Возвращает фиксированный token marker для обоих тестовых аккаунтов.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(match key.rsplit_once(':').map(|(_, nonce)| nonce) {
            Some("00000000-0000-0000-0000-000000000000") => Some("local-refresh".into()),
            Some(PEER) => Some("local-peer-refresh".into()),
            _ => None,
        })
    }

    /// Тест не меняет token marker.
    fn save(&self, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }

    /// Подтверждает отзыв уже завершённой тестовой сессии.
    fn remove(&self, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Создаёт Runtime с тестовым secret store, который позволяет проверить настоящий logout.
fn start_calendar_runtime(
    profile: &std::path::Path,
    account: AccountRecord,
) -> (RuntimeClient, RuntimeEvents) {
    let ca = CertificateDer::from_pem_slice(include_bytes!(
        "../../../../../../tests/fixtures/tls/ca.pem"
    ))
    .unwrap();
    RuntimeClient::start_for_test(
        profile.into(),
        account,
        Arc::new(LocalIam),
        Arc::new(CalendarSecrets),
        ca.to_vec(),
    )
    .unwrap()
}

/// Возвращает стабильный аккаунт ID, вычисленный из тестового URL и пользователя.
fn account_id_for(server: &Server, user: &str) -> workspace_core::context::AccountId {
    let identity = format!("{}\0{user}", server.address);
    workspace_core::context::AccountId(
        Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes()).to_string(),
    )
}
