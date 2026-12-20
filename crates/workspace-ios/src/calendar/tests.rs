//! Проверяет мобильный календарь через Core и локальный HTTPS с изолированным профилем.

use std::{future::Future, time::Duration};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{
    MobileAuth,
    login::OwnerContext as MobileOwner,
    session::tests::{auth_for_server, sign_in},
};

use super::*;

const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");

/// Даёт тесту точку остановки между HTTP-запросом и ответом.
struct Api {
    listener: TcpListener, // Один порт на тест.
    tls: TlsAcceptor,      // TLS с сертификатом из фикстур Core.
}

/// HTTPS-соединение, готовое принять ответ теста.
type Socket = TlsStream<tokio::net::TcpStream>;

impl Api {
    /// Создаёт HTTPS-сервер, два отдельных аккаунта и мобильный профиль.
    async fn start() -> (Self, MobileAuth, MobileOwner, u64, MobileOwner, u64) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("https://{}", listener.local_addr().unwrap());
        let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        let auth = auth_for_server(Some(server));
        let alice = sign_in(&auth, "alice");
        let boris = sign_in(&auth, "boris");
        let snapshots = auth.snapshot();
        let generation = |owner: &OwnerContext| {
            snapshots
                .iter()
                .find(|row| &row.context == owner)
                .unwrap()
                .generation
                .0
        };
        let alice_generation = generation(&alice);
        let boris_generation = generation(&boris);
        let mobile = MobileAuth::with_calendar_ca(
            auth,
            CertificateDer::from_pem_slice(CA).unwrap().to_vec(),
        );
        (
            Self {
                listener,
                tls: TlsAcceptor::from(Arc::new(tls)),
            },
            mobile,
            alice.into(),
            alice_generation,
            boris.into(),
            boris_generation,
        )
    }

    /// Проверяет, что клиент использовал только GET, нужный URL и токен первого аккаунта.
    async fn request(&self, path: &str, query: &[&str]) -> Socket {
        let (stream, _) = step("подключение к календарю", self.listener.accept())
            .await
            .unwrap();
        let stream = step("TLS календаря", self.tls.accept(stream))
            .await
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        step("строка HTTP", reader.read_line(&mut line))
            .await
            .unwrap();
        let mut parts = line.split_whitespace();
        assert_eq!(parts.next(), Some("GET"));
        let target = parts.next().unwrap();
        let (actual_path, actual_query) = target.split_once('?').unwrap_or((target, ""));
        assert_eq!(actual_path, format!("/api/workspace/v1/{path}"));
        let actual_query: Vec<_> = actual_query
            .split('&')
            .filter(|part| !part.is_empty())
            .collect();
        assert_eq!(actual_query, query);
        let mut authorized = false;
        loop {
            line.clear();
            let size = step("заголовки HTTP", reader.read_line(&mut line))
                .await
                .unwrap();
            if size == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("authorization")
            {
                authorized = value.trim() == "Bearer access-alice";
            }
        }
        assert!(authorized, "запрос пошёл от другого владельца");
        reader.into_inner()
    }

    /// Отвечает одним JSON-объектом, массивом или кодом ошибки.
    async fn respond(mut stream: Socket, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        step("ответ календаря", stream.write_all(response.as_bytes()))
            .await
            .unwrap();
    }

    /// Возвращает каталог календарей и принимает запрос диапазона.
    async fn day(&self, query: &[&str]) -> Socket {
        let catalog = self
            .request("calendar/calendars/", &["page_limit=100"])
            .await;
        Self::respond(catalog, "200 OK", CATALOG).await;
        self.request("calendar/events/", query).await
    }
}

/// Ставит тайм-аут на ожидание конкретного шага.
async fn step<T>(name: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("не дождались шага «{name}»"))
}

const EVENT: &str = "00000000-0000-0000-0000-000000000003";
const OTHER: &str = "00000000-0000-0000-0000-000000000004";
const CALENDAR: &str = "00000000-0000-0000-0000-000000000005";
const CATALOG: &str = r#"[{"uuid":"00000000-0000-0000-0000-000000000005","name":"Рабочий","primary":true,"read_only":false,"project_id":"project"}]"#;
const FROM: &str = "2026-03-08T05:00:00Z";
const TO: &str = "2026-03-09T04:00:00Z";
const QUERY: &[&str] = &[
    "ends_after=2026-03-08T05%3A00%3A00Z",
    "starts_before=2026-03-09T04%3A00%3A00Z",
    "page_limit=100",
];

/// Возвращает запись в формате Calendar API.
fn event_json(id: &str, calendar: &str, start: &str, end: &str) -> String {
    format!(
        r#"{{"uuid":"{id}","calendar_uuid":"{calendar}","project_id":"project","payload":{{"kind":"event","title":"Обзор","starts_at":"{start}","ends_at":"{end}","description":"Детали","location":"Офис"}}}}"#
    )
}

/// Подготавливает событие внутри 23-часового дня с переходом на летнее время.
fn event_inside_day(id: &str, calendar: &str) -> String {
    event_json(
        id,
        calendar,
        "2026-03-08T10:00:00.123456Z",
        "2026-03-08T11:00:00Z",
    )
}

/// Загружает известную строку для проверок карточки и смены входа.
async fn read_day(
    api: &Api,
    mobile: &MobileAuth,
    owner: &MobileOwner,
    generation: u64,
) -> MobileCalendarRow {
    let (result, ()) = tokio::join!(
        mobile.load_calendar_day(owner.clone(), generation, FROM.into(), TO.into()),
        async {
            let stream = api.day(QUERY).await;
            let inside = event_inside_day(EVENT, CALENDAR);
            let ending_at_start = event_json(OTHER, CALENDAR, "2026-03-08T04:00:00Z", FROM);
            let starting_at_end = event_json(OTHER, CALENDAR, TO, "2026-03-09T05:00:00Z");
            Api::respond(
                stream,
                "200 OK",
                &format!("[{inside},{ending_at_start},{starting_at_end}]"),
            )
            .await;
        }
    );
    let mut rows = result.unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

/// Читает полуоткрытое UTC окно и открывает только подтверждённое событие календаря.
#[tokio::test]
async fn reads_short_day_and_validates_calendar_event_detail() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let row = read_day(&api, &mobile, &owner, generation).await;
    assert_eq!(row.id, EVENT);
    assert_eq!(row.calendar_id, CALENDAR);
    assert_eq!(row.title, "Обзор");
    assert_eq!(row.starts_at, "2026-03-08T10:00:00.123456Z");
    assert_eq!(row.ends_at, "2026-03-08T11:00:00Z");
    assert_eq!(row.description.as_deref(), Some("Детали"));
    assert_eq!(row.location.as_deref(), Some("Офис"));

    let (detail, ()) = tokio::join!(
        mobile.load_calendar_event(owner.clone(), generation, row.event.clone()),
        async {
            let stream = api.request(&format!("calendar/events/{EVENT}"), &[]).await;
            Api::respond(stream, "200 OK", &event_inside_day(EVENT, CALENDAR)).await;
            let catalog = api
                .request("calendar/calendars/", &["page_limit=100"])
                .await;
            Api::respond(catalog, "200 OK", CATALOG).await;
        },
    );
    let detail = detail.unwrap().unwrap();
    assert_eq!(detail.id, row.id);
    assert_eq!(detail.calendar_id, row.calendar_id);
    assert_eq!(detail.starts_at, row.starts_at);
    assert_eq!(detail.description, row.description);
    assert_eq!(detail.location, row.location);

    for body in [
        event_inside_day(OTHER, CALENDAR),
        event_inside_day(EVENT, OTHER),
    ] {
        let (detail, ()) = tokio::join!(
            mobile.load_calendar_event(owner.clone(), generation, row.event.clone()),
            async {
                let stream = api.request(&format!("calendar/events/{EVENT}"), &[]).await;
                Api::respond(stream, "200 OK", &body).await;
                if body.contains(OTHER) && !body.contains(&format!(r#""uuid":"{OTHER}""#)) {
                    let catalog = api
                        .request("calendar/calendars/", &["page_limit=100"])
                        .await;
                    Api::respond(catalog, "200 OK", CATALOG).await;
                }
            },
        );
        assert_eq!(detail.err(), Some(MobileCalendarError::Unavailable));
    }

    for (body, expected) in [
        (r#"{"type":"RecordNotFound"}"#, None),
        ("{}", Some(MobileCalendarError::Unavailable)),
    ] {
        let (detail, ()) = tokio::join!(
            mobile.load_calendar_event(owner.clone(), generation, row.event.clone()),
            async {
                let stream = api.request(&format!("calendar/events/{EVENT}"), &[]).await;
                Api::respond(stream, "404 Not Found", body).await;
            },
        );
        match expected {
            Some(error) => assert_eq!(detail.err(), Some(error)),
            None => assert!(detail.unwrap().is_none()),
        }
    }
}

/// Различает пустой день, запрещённый доступ, ошибку сервиса и некорректное окно.
#[tokio::test]
async fn distinguishes_empty_long_day_from_invalid_range_and_failure() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let long_from = "2026-11-01T04:00:00Z";
    let long_to = "2026-11-02T05:00:00Z";
    let (empty, ()) = tokio::join!(
        mobile.load_calendar_day(owner.clone(), generation, long_from.into(), long_to.into()),
        async {
            let stream = api
                .day(&[
                    "ends_after=2026-11-01T04%3A00%3A00Z",
                    "starts_before=2026-11-02T05%3A00%3A00Z",
                    "page_limit=100",
                ])
                .await;
            Api::respond(stream, "200 OK", "[]").await;
        },
    );
    assert!(empty.unwrap().is_empty());

    let invalid = step(
        "проверка границ",
        mobile.load_calendar_day(owner.clone(), generation, TO.into(), FROM.into()),
    )
    .await;
    assert_eq!(invalid.err(), Some(MobileCalendarError::InvalidRange));

    for (status, error) in [
        ("403 Forbidden", MobileCalendarError::Denied),
        ("503 Service Unavailable", MobileCalendarError::Unavailable),
    ] {
        let (failure, ()) = tokio::join!(
            mobile.load_calendar_day(owner.clone(), generation, FROM.into(), TO.into()),
            async {
                let stream = api.day(QUERY).await;
                Api::respond(stream, status, "{}").await;
            },
        );
        assert_eq!(failure.err(), Some(error));
    }

    let (wrong_calendar, ()) = tokio::join!(
        mobile.load_calendar_day(owner, generation, FROM.into(), TO.into()),
        async {
            let stream = api.day(QUERY).await;
            let wrong = event_inside_day(EVENT, OTHER);
            Api::respond(stream, "200 OK", &format!("[{wrong}]")).await;
        },
    );
    assert_eq!(wrong_calendar.err(), Some(MobileCalendarError::Unavailable));
}

/// Отбрасывает запросы другого входа и поздний ответ после выхода из аккаунта.
#[tokio::test]
async fn rejects_wrong_scope_and_late_detail_after_logout() {
    let (api, mobile, owner, generation, other_owner, other_generation) = Api::start().await;
    let row = read_day(&api, &mobile, &owner, generation).await;

    let mut wrong_owner = owner.clone();
    wrong_owner.project_id = "wrong-project".into();
    let wrong = step(
        "проверка аккаунта",
        mobile.load_calendar_day(wrong_owner, generation, FROM.into(), TO.into()),
    )
    .await;
    assert_eq!(wrong.err(), Some(MobileCalendarError::StaleSession));

    for (request_owner, request_generation) in [
        (other_owner, other_generation),
        (owner.clone(), generation + 10),
    ] {
        let wrong = step(
            "проверка области карточки",
            mobile.load_calendar_event(request_owner, request_generation, row.event.clone()),
        )
        .await;
        assert_eq!(wrong.err(), Some(MobileCalendarError::StaleSession));
    }

    let (late, ()) = tokio::join!(
        mobile.load_calendar_event(owner.clone(), generation, row.event),
        async {
            let stream = api.request(&format!("calendar/events/{EVENT}"), &[]).await;
            step("выход первого аккаунта", mobile.logout(owner, generation))
                .await
                .unwrap();
            Api::respond(stream, "200 OK", &event_inside_day(EVENT, CALENDAR)).await;
        },
    );
    assert_eq!(late.err(), Some(MobileCalendarError::StaleSession));
}
