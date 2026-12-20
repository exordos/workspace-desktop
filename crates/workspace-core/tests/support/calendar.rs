//! Проверяет Calendar по локальному HTTPS: чтение, создание событий и подключения CalDAV.
//! Использует общую тестовую авторизацию, чтобы проверить токен и поколение.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    calendar::{CalDavError, CalDavStatus, CalendarClient, CalendarError, CalendarRange},
};

use super::Fixture;

const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
const API: &str = "/api/workspace/v1";
const TOKEN: &str = "calendar-reader";
const FIRST: Uuid = Uuid::from_u128(101);
const SECOND: Uuid = Uuid::from_u128(102);

/// Описывает один ожидаемый запрос и тело, которое вернёт локальный сервер.
struct Step {
    path: String,           // Точный путь с query параметрами.
    request: Option<Value>, // Ожидаемое тело POST, None означает GET.
    disconnect: bool,       // Оборвать ответ после получения запроса.
    status: u16,            // HTTP статус ответа.
    headers: String,        // Заголовки пагинации или ответа.
    body: String,           // Тело JSON либо намеренно неверное тело.
    pause: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>, // Сигналы для проверки запоздалого ответа.
}

impl Step {
    /// Создаёт успешный ответ на заданный URI.
    fn ok(path: impl Into<String>, body: Value) -> Self {
        Self {
            path: path.into(),
            request: None,
            disconnect: false,
            status: 200,
            headers: String::new(),
            body: body.to_string(),
            pause: None,
        }
    }

    /// Указывает ожидаемое тело запроса POST.
    fn post(mut self, body: Value) -> Self {
        self.request = Some(body);
        self
    }

    /// Обрывает соединение до отправки ответа.
    fn disconnect(mut self) -> Self {
        self.disconnect = true;
        self
    }

    /// Заменяет статус, не меняя ожидаемый запрос.
    fn status(mut self, status: u16, body: impl Into<String>) -> Self {
        self.status = status;
        self.body = body.into();
        self
    }

    /// Добавляет opaque continuation cursor.
    fn marker(mut self, value: &str) -> Self {
        self.headers = format!("X-Pagination-Marker: {value}\r\n");
        self
    }
}

/// Поднимает HTTPS сервер и проверяет каждый запрос с токеном календарного входа.
struct Server {
    origin: String,            // HTTPS корень тестового сервера.
    stop: oneshot::Sender<()>, // Сигнал завершения сервера.
    worker: JoinHandle<()>,    // Задача, проверяющая запросы.
}

impl Server {
    /// Запускает сервер на loopback порту и обслуживает заданные ответы по порядку.
    async fn start(steps: Vec<Step>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        let tls = TlsAcceptor::from(Arc::new(config));
        let (stop, mut stopping) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let mut steps = VecDeque::from(steps);
            loop {
                tokio::select! {
                    biased;
                    connection = listener.accept() => {
                        let (socket, _) = connection.unwrap();
                        let step = steps.pop_front().expect("Calendar sent an unexpected request");
                        let mut stream = BufReader::new(tls.accept(socket).await.unwrap());
                        let mut line = String::new();
                        stream.read_line(&mut line).await.unwrap();
                        let method = if step.request.is_some() { "POST" } else { "GET" };
                        assert_eq!(line, format!("{method} {API}/{} HTTP/1.1\r\n", step.path));
                        let mut auth = None;
                        let mut content_length = 0;
                        loop {
                            line.clear();
                            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                            if line == "\r\n" { break; }
                            if let Some((name, value)) = line.trim().split_once(':') {
                                if name.eq_ignore_ascii_case("authorization") {
                                    auth = Some(value.trim().to_owned());
                                } else if name.eq_ignore_ascii_case("content-length") {
                                    content_length = value.trim().parse::<usize>().unwrap();
                                }
                            }
                        }
                        assert_eq!(auth.as_deref(), Some(format!("Bearer {TOKEN}").as_str()));
                        if let Some(expected) = step.request {
                            let mut body = vec![0; content_length];
                            stream.read_exact(&mut body).await.unwrap();
                            let actual: Value = serde_json::from_slice(&body).unwrap();
                            assert!(actual == expected, "Calendar sent unexpected POST fields");
                        }
                        if let Some((ready, release)) = step.pause {
                            ready.send(()).unwrap();
                            release.await.unwrap();
                        }
                        if step.disconnect {
                            continue;
                        }
                        let response = format!("HTTP/1.1 {} response\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\n{}", step.status, step.body.len(), step.headers, step.body);
                        stream.get_mut().write_all(response.as_bytes()).await.unwrap();
                        stream.get_mut().shutdown().await.unwrap();
                    }
                    _ = &mut stopping => break,
                }
            }
            assert!(
                steps.is_empty(),
                "Calendar did not send all expected requests"
            );
        });
        Self {
            origin,
            stop,
            worker,
        }
    }

    /// Проверяет, что сервер завершился после обработки всех ожидаемых запросов.
    async fn verify(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), self.worker)
            .await
            .expect("Calendar HTTPS server did not stop")
            .unwrap();
    }

    /// Собирает клиент с CA локального HTTPS сервера и текущим поколением Fixture.
    fn client(&self, fixture: &Fixture) -> CalendarClient {
        let ca = CertificateDer::from_pem_slice(CA).unwrap();
        CalendarClient::with_private_ca(fixture.auth.clone(), ca.as_ref()).unwrap()
    }

    /// Входит в тестовый Workspace и возвращает точное поколение сессии.
    fn login(
        &self,
        fixture: &Fixture,
    ) -> (
        workspace_core::context::OwnerContext,
        workspace_core::context::SessionGeneration,
    ) {
        let owner = fixture.login_at(&self.origin, TOKEN);
        let generation = fixture
            .auth
            .snapshot()
            .into_iter()
            .find(|session| session.context == owner)
            .unwrap()
            .generation;
        (owner, generation)
    }
}

/// Создаёт DTO календаря в формате Workspace API.
fn calendar(id: Uuid, name: &str) -> Value {
    json!({"uuid": id, "name": name, "primary": false, "read_only": false, "project_id": "project"})
}

/// Создаёт DTO события для read endpoint.
fn event(id: Uuid, start: &str, end: &str, title: &str) -> Value {
    json!({"uuid": id, "calendar_uuid": FIRST, "project_id": "project", "payload": {"kind": "event", "title": title, "starts_at": start, "ends_at": end}})
}

/// Проверяет токен, opaque cursor и объединение календарей с двух страниц.
#[tokio::test]
async fn calendars_reads_every_page_with_current_iam_token() {
    let cursor = "opaque=cursor/+?";
    let server = Server::start(vec![
        Step::ok(
            "calendar/calendars/?page_limit=100",
            json!([calendar(FIRST, "Main")]),
        )
        .marker(cursor),
        Step::ok(
            "calendar/calendars/?page_limit=100&page_marker=opaque%3Dcursor%2F%2B%3F",
            json!([calendar(SECOND, "Shared")]),
        ),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let rows = server
        .client(&fixture)
        .calendars(&owner, generation)
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![FIRST, SECOND]
    );
    server.verify().await;
}

/// Проверяет UTC overlap на half-open границах и точность микросекунд.
#[tokio::test]
async fn event_range_uses_ends_after_starts_before_and_filters_edges() {
    let from = "2026-01-01T00:00:00.000001Z";
    let to = "2026-01-02T00:00:00.000001Z";
    let server = Server::start(vec![Step::ok(
        "calendar/events/?ends_after=2026-01-01T00%3A00%3A00.000001Z&starts_before=2026-01-02T00%3A00%3A00.000001Z&page_limit=100",
        json!([
            event(FIRST, "2026-01-01T23:00:00Z", "2026-01-02T00:00:00.000001Z", "overlaps"),
            event(SECOND, "2026-01-02T00:00:00.000001Z", "2026-01-02T01:00:00Z", "excluded"),
        ]),
    )]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let rows = server
        .client(&fixture)
        .events_in_range(&owner, generation, CalendarRange::new(from, to).unwrap())
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![FIRST]
    );
    server.verify().await;
}

/// Отличает отсутствующую запись от ошибочного 404 и запрета доступа.
#[tokio::test]
async fn event_not_found_requires_record_not_found_and_forbidden_is_preserved() {
    let missing = Server::start(vec![
        Step::ok(
            "calendar/events/00000000-0000-0000-0000-000000000065",
            json!({"type":"RecordNotFound"}),
        )
        .status(404, r#"{"type":"RecordNotFound"}"#),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = missing.login(&fixture);
    assert_eq!(
        missing
            .client(&fixture)
            .event(&owner, generation, Uuid::from_u128(101))
            .await
            .unwrap(),
        None
    );
    missing.verify().await;

    let denied = Server::start(vec![
        Step::ok(
            "calendar/events/00000000-0000-0000-0000-000000000065",
            json!({}),
        )
        .status(403, "{}"),
    ])
    .await;
    let (owner, generation) = denied.login(&fixture);
    assert_eq!(
        denied
            .client(&fixture)
            .event(&owner, generation, Uuid::from_u128(101))
            .await,
        Err(CalendarError::Forbidden)
    );
    denied.verify().await;

    let bad_route = Server::start(vec![
        Step::ok(
            "calendar/events/00000000-0000-0000-0000-000000000065",
            json!({}),
        )
        .status(404, "<html>not found</html>"),
    ])
    .await;
    let (owner, generation) = bad_route.login(&fixture);
    assert_eq!(
        bad_route
            .client(&fixture)
            .event(&owner, generation, Uuid::from_u128(101))
            .await,
        Err(CalendarError::InvalidResponse)
    );
    bad_route.verify().await;
}

/// Отбрасывает HTTP ответ, если владелец вышел из аккаунта во время запроса.
#[tokio::test]
async fn late_calendar_response_is_rejected_after_logout() {
    let (ready, arrived) = oneshot::channel();
    let (release, response) = oneshot::channel();
    let server = Server::start(vec![Step {
        path: "calendar/calendars/?page_limit=100".into(),
        request: None,
        disconnect: false,
        status: 200,
        headers: String::new(),
        body: "[]".into(),
        pause: Some((ready, response)),
    }])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let request = tokio::spawn(async move { client.calendars(&owner, generation).await });
    arrived.await.unwrap();
    let snapshot = fixture
        .auth
        .snapshot()
        .into_iter()
        .find(|session| session.generation == generation)
        .unwrap();
    fixture
        .auth
        .logout_generation(&snapshot.context, generation)
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(
        request.await.unwrap(),
        Err(CalendarError::Auth(AuthError::SessionUnavailable))
    );
    server.verify().await;
}

const CALDAV_PATH: &str = "external_accounts/";
const CALDAV_URL: &str = "https://calendar.example.test/dav/";
const CALDAV_USERNAME: &str = "test-caldav-user";
const CALDAV_SECRET: &str = "synthetic-caldav-password";

/// Собирает точное ожидаемое тело создания с фиктивным паролем.
fn caldav_request(id: Uuid) -> Value {
    json!({
        "uuid": id,
        "provider": "caldav",
        "settings": {"url": CALDAV_URL, "username": CALDAV_USERNAME, "password": CALDAV_SECRET}
    })
}

/// Возвращает запись с намеренно подставленным секретом в полях ответа.
fn caldav_response(id: Uuid, status: &str) -> Value {
    json!({
        "uuid": id,
        "project_id": "project",
        "provider": "caldav",
        "capabilities": ["calendar"],
        "status": status,
        "disabled": false,
        "settings": {"url": CALDAV_URL, "username": CALDAV_USERNAME, "password": CALDAV_SECRET},
        "error_description": CALDAV_SECRET
    })
}

/// Читает фильтрованные страницы, включая новое состояние без секрета в публичной модели.
#[tokio::test]
async fn caldav_lists_pages_without_using_private_response_fields() {
    let path = format!("{CALDAV_PATH}?provider=caldav&page_limit=100");
    let server = Server::start(vec![
        Step::ok(&path, json!([caldav_response(FIRST, "syncing")])).marker("next"),
        Step::ok(
            format!("{path}&page_marker=next"),
            json!([caldav_response(SECOND, "future-state")]),
        ),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let list = server
        .client(&fixture)
        .caldav_connections(&owner, generation)
        .await
        .unwrap();
    assert_eq!(
        list.iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        vec![
            (FIRST, CalDavStatus::Syncing),
            (SECOND, CalDavStatus::Unknown)
        ]
    );
    assert!(!format!("{list:?}").contains(CALDAV_SECRET));
    server.verify().await;
}

/// Сверяет UUID после потери ответа и сохраняет серверный статус первого импорта.
#[tokio::test]
async fn caldav_create_recovers_a_lost_response_without_another_post() {
    let server = Server::start(vec![
        Step::ok(CALDAV_PATH, json!(null))
            .post(caldav_request(FIRST))
            .disconnect(),
        Step::ok(
            format!("{CALDAV_PATH}{FIRST}"),
            caldav_response(FIRST, "new"),
        ),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let connection = server
        .client(&fixture)
        .create_caldav_connection(
            &owner,
            generation,
            FIRST,
            CALDAV_URL,
            CALDAV_USERNAME,
            CALDAV_SECRET.into(),
        )
        .await
        .unwrap();
    assert_eq!(connection.id, FIRST);
    assert_eq!(connection.status, CalDavStatus::New);
    assert!(!format!("{connection:?}").contains(CALDAV_SECRET));
    server.verify().await;
}

/// Сохраняет UUID при совмещении неоднозначного создания и невалидной записи сверки.
#[tokio::test]
async fn caldav_create_keeps_attempt_id_if_read_cannot_confirm_identity() {
    let mut invalid = caldav_response(FIRST, "new");
    invalid["project_id"] = json!("foreign-project");
    let server = Server::start(vec![
        Step::ok(CALDAV_PATH, json!(null))
            .post(caldav_request(FIRST))
            .status(500, CALDAV_SECRET),
        Step::ok(format!("{CALDAV_PATH}{FIRST}"), invalid),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let result = server
        .client(&fixture)
        .create_caldav_connection(
            &owner,
            generation,
            FIRST,
            CALDAV_URL,
            CALDAV_USERNAME,
            CALDAV_SECRET.into(),
        )
        .await;
    assert_eq!(result, Err(CalDavError::UnknownOutcome(FIRST)));
    assert!(!format!("{result:?}").contains(CALDAV_SECRET));
    server.verify().await;
}

/// Возвращает отказ и ошибку проверки без исходного текста ответа.
#[tokio::test]
async fn caldav_create_reports_denial_and_validation_without_exposing_response() {
    let server = Server::start(vec![
        Step::ok(CALDAV_PATH, json!(null))
            .post(caldav_request(FIRST))
            .status(403, CALDAV_SECRET),
        Step::ok(CALDAV_PATH, json!(null))
            .post(caldav_request(SECOND))
            .status(400, CALDAV_SECRET),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    for (id, expected) in [
        (FIRST, CalDavError::Forbidden),
        (SECOND, CalDavError::Validation),
    ] {
        let error = client
            .create_caldav_connection(
                &owner,
                generation,
                id,
                CALDAV_URL,
                CALDAV_USERNAME,
                CALDAV_SECRET.into(),
            )
            .await
            .unwrap_err();
        assert_eq!(error, expected);
        assert!(!error.to_string().contains(CALDAV_SECRET));
    }
    for url in [
        "http://calendar.example.test/",
        "https://@calendar.example.test/",
        "https://user@calendar.example.test/",
        "https://calendar.example.test/?token=demo",
        "https://calendar.example.test/#",
    ] {
        assert_eq!(
            client
                .create_caldav_connection(
                    &owner,
                    generation,
                    FIRST,
                    url,
                    CALDAV_USERNAME,
                    CALDAV_SECRET.into(),
                )
                .await,
            Err(CalDavError::Validation)
        );
    }
    server.verify().await;
}

/// Отбрасывает созданное подключение при выходе из сессии во время POST.
#[tokio::test]
async fn caldav_create_discards_a_response_from_the_previous_session_generation() {
    let (ready, arrived) = oneshot::channel();
    let (release, response) = oneshot::channel();
    let mut step = Step::ok(CALDAV_PATH, caldav_response(FIRST, "new")).post(caldav_request(FIRST));
    step.status = 201;
    step.pause = Some((ready, response));
    let server = Server::start(vec![step]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let previous_owner = owner.clone();
    let request = tokio::spawn(async move {
        client
            .create_caldav_connection(
                &previous_owner,
                generation,
                FIRST,
                CALDAV_URL,
                CALDAV_USERNAME,
                CALDAV_SECRET.into(),
            )
            .await
    });
    timeout(Duration::from_secs(10), arrived)
        .await
        .expect("Calendar did not send the CalDAV POST")
        .unwrap();
    fixture.auth.logout_generation(&owner, generation).unwrap();
    release.send(()).unwrap();
    assert_eq!(
        request.await.unwrap(),
        Err(CalDavError::Auth(AuthError::SessionUnavailable))
    );
    server.verify().await;
}

#[path = "calendar_create.rs"]
mod create;
