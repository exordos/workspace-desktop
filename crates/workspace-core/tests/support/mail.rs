//! Проверяет штатные запросы почты по локальному HTTPS.
//! Поднимает сервер с заданными ответами, затем проверяет чтение, ошибки и смену сессии.

#[path = "mail/attachments.rs"]
mod attachments;
#[path = "mail/drafts.rs"]
mod drafts;
#[path = "mail/events.rs"]
mod events;
#[path = "mail/mailboxes.rs"]
mod mailboxes;
#[path = "mail/write.rs"]
mod write;

use std::{collections::VecDeque, num::NonZeroU32, sync::Arc, time::Duration};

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
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    context::{OwnerContext, SessionGeneration},
    mail::{
        CreateFolder, DeliveryStatus, FolderKind, MailClient, MailError, MailboxStatus,
        MessageAction, MessageQuery, MessageScope,
    },
};

use super::Fixture;

pub(super) const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
const API: &str = "/api/workspace/v1";
const A: &str = "mail-reader-a";
const B: &str = "mail-reader-b";
const ACCOUNT: Uuid = Uuid::from_u128(10);
const DISABLED: Uuid = Uuid::from_u128(11);
const INBOX: Uuid = Uuid::from_u128(20);
const LOCAL: Uuid = Uuid::from_u128(21);
const FIRST: Uuid = Uuid::from_u128(30);
const SECOND: Uuid = Uuid::from_u128(31);
const NATIVE: Uuid = Uuid::from_u128(32);
const THIRD: Uuid = Uuid::from_u128(33);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Ожидаемый запрос и ответ тестового сервера.
pub(super) struct Step {
    method: &'static str,   // Метод, который должен использовать клиент.
    payload: Option<Value>, // JSON команды или None для запроса без тела.
    multipart: Option<(&'static str, &'static str)>, // Имя и содержимое ожидаемого вложения владельца.
    path: String,       // Точный путь вместе с закодированными параметрами.
    user: &'static str, // Тестовый токен этого аккаунта.
    status: u16,        // HTTP-статус ответа.
    headers: String,    // Дополнительные заголовки ответа.
    body: String,       // Исходное тело, в том числе намеренно неверный JSON.
    disconnect: bool,   // Сервер принял запрос и оборвал соединение без ответа.
    pause: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>, // Сигналы до и после смены входа.
}

impl Step {
    /// Возвращает успешный JSON для указанного запроса.
    pub(super) fn get(user: &'static str, path: impl Into<String>, body: Value) -> Self {
        Self {
            method: "GET",
            payload: None,
            multipart: None,
            path: path.into(),
            user,
            status: 200,
            headers: String::new(),
            body: body.to_string(),
            disconnect: false,
            pause: None,
        }
    }

    /// Сверяет одну попытку POST и возвращает заданный JSON.
    fn post(user: &'static str, path: impl Into<String>, sent: Option<Value>, body: Value) -> Self {
        Self {
            method: "POST",
            payload: sent,
            ..Self::get(user, path, body)
        }
    }

    /// Подменяет ожидаемый HTTP-статус.
    pub(super) fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// Имитирует потерю ответа после получения тела команды.
    pub(super) fn lost(mut self) -> Self {
        self.disconnect = true;
        self
    }

    /// Добавляет UUID, который сервер печатает в заголовке продолжения.
    pub(super) fn marker(mut self, id: Uuid) -> Self {
        self.headers = format!("X-Pagination-Marker: {id}\r\n");
        self
    }

    /// Добавляет фактический размер страницы в заголовок Workspace.
    pub(super) fn page_limit(mut self, limit: u16) -> Self {
        self.headers
            .push_str(&format!("X-Pagination-Limit: {limit}\r\n"));
        self
    }

    /// Сверяет точный путь DELETE без тела и возвращает заданный статус.
    pub(super) fn delete(user: &'static str, path: impl Into<String>, status: u16) -> Self {
        Self {
            method: "DELETE",
            status,
            body: String::new(),
            ..Self::get(user, path, Value::Null)
        }
    }

    /// Сверяет один PUT с полным JSON команды и возвращает заданный ответ.
    pub(super) fn put(
        user: &'static str,
        path: impl Into<String>,
        sent: Value,
        body: Value,
    ) -> Self {
        Self {
            method: "PUT",
            payload: Some(sent),
            ..Self::get(user, path, body)
        }
    }

    /// Приостанавливает ответ после того, как сервер целиком принял запрос.
    pub(super) fn pause(
        mut self,
        ready: oneshot::Sender<()>,
        resume: oneshot::Receiver<()>,
    ) -> Self {
        self.pause = Some((ready, resume));
        self
    }
}

/// HTTPS-сервер, который сверяет все обращения с ожидаемым списком.
pub(super) struct Server {
    origin: String,            // Корневой URL сервера, где выдаются письма.
    stop: oneshot::Sender<()>, // Запрос на завершение проверки.
    worker: JoinHandle<()>,    // Задача, которая сообщает о лишних и пропущенных запросах.
}

impl Server {
    /// Слушает временный порт и проверяет авторизацию и каждый путь.
    pub(super) async fn start(steps: Vec<Step>) -> Self {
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
            let mut paused_responses = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    connection = listener.accept() => {
                        let (socket, _) = connection.unwrap();
                        let step = steps.pop_front().expect("лишний HTTPS-запрос");
                        let mut tls = BufReader::new(tls.accept(socket).await.unwrap());
                        let mut line = String::new();
                        tls.read_line(&mut line).await.unwrap();
                        assert_eq!(line, format!("{} {API}/{} HTTP/1.1\r\n", step.method, step.path));
                        let mut header = None;
                        let mut length = 0;
                        let mut media_type = None;
                        let mut transfer_encoding = false;
                        loop {
                            line.clear();
                            assert_ne!(tls.read_line(&mut line).await.unwrap(), 0);
                            if line == "\r\n" {
                                break;
                            }
                            if let Some((name, value)) = line.trim().split_once(':') {
                                match name.to_ascii_lowercase().as_str() {
                                    "authorization" => header = Some(value.trim().to_owned()),
                                    "content-length" => length = value.trim().parse().unwrap(),
                                    "content-type" => media_type = Some(value.trim().to_owned()),
                                    "transfer-encoding" => transfer_encoding = true,
                                    _ => {}
                                }
                            }
                        }
                        assert_eq!(header.unwrap(), format!("Bearer {}", step.user));
                        if let Some((name, contents)) = step.multipart {
                            assert!(media_type.unwrap().starts_with("multipart/form-data; boundary="));
                            let mut body = vec![0; length];
                            tls.read_exact(&mut body).await.unwrap();
                            let body = String::from_utf8(body).unwrap();
                            assert!(body.contains("name=\"acl\"\r\n\r\n{\"mode\":\"owner\"}\r\n"));
                            assert!(body.contains(&format!("name=\"file\"; filename=\"{name}\"")));
                            assert!(body.contains(&format!("\r\n\r\n{contents}\r\n")));
                            assert!(!body.contains("name=\"stream_uuid\""));
                        } else if let Some(expected) = step.payload {
                            assert_eq!(media_type.as_deref(), Some("application/json"));
                            let mut body = vec![0; length];
                            tls.read_exact(&mut body).await.unwrap();
                            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
                        } else {
                            assert_eq!(length, 0);
                            assert!(!transfer_encoding);
                        }
                        let response = async move {
                            if !step.disconnect {
                                let response = format!(
                                    "HTTP/1.1 {} response\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\n{}",
                                    step.status, step.body.len(), step.headers, step.body,
                                );
                                tls.get_mut().write_all(response.as_bytes()).await.unwrap();
                                tls.get_mut().shutdown().await.unwrap();
                            }
                        };
                        if let Some((ready, pause)) = step.pause {
                            // Пока этот ответ ждёт сигнала, сервер может принять следующий запрос.
                            ready.send(()).unwrap();
                            paused_responses.spawn(async move {
                                pause.await.unwrap();
                                response.await;
                            });
                        } else {
                            response.await;
                        }
                    }
                    _ = &mut stopping => break,
                }
            }
            while let Some(response) = paused_responses.join_next().await {
                response.unwrap();
            }
            assert!(
                steps.is_empty(),
                "клиент пропустил запрос {:?}",
                steps.front().map(|step| &step.path)
            );
        });
        Self {
            origin,
            stop,
            worker,
        }
    }

    /// Завершает работу сервера и проверяет все запросы.
    pub(super) async fn verify(self) {
        self.stop.send(()).unwrap();
        timeout(TIMEOUT, self.worker)
            .await
            .expect("тестовый HTTPS-сервер не завершился")
            .unwrap();
    }

    /// Собирает почтовый клиент с авторизацией из общего тестового окружения.
    fn client(&self, fixture: &Fixture) -> MailClient {
        let ca = CertificateDer::from_pem_slice(CA).unwrap();
        MailClient::with_private_ca(fixture.auth.clone(), ca.as_ref()).unwrap()
    }

    /// Выполняет вход и находит поколение именно этого пользователя.
    pub(super) fn login(&self, fixture: &Fixture, user: &str) -> (OwnerContext, SessionGeneration) {
        let owner = fixture.login_at(&self.origin, user);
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

/// Создаёт объект письма в том же формате, что список и карточка Workspace API.
fn message(id: Uuid, mailbox: Option<Uuid>, parts: Value) -> Value {
    json!({
        "uuid": id, "project_id": "project", "folder_uuid": if mailbox.is_some() { INBOX } else { LOCAL },
        "external_account_uuid": mailbox, "created_at": "2026-11-27T18:45:00.000000Z",
        "sent_at": "2026-11-27T18:42:00.000000Z", "from_address": "sender@example.org",
        "to_addresses": ["reader@example.org"], "cc_addresses": ["cc@example.org"], "bcc_addresses": [],
        "subject": "Сводка", "read": false, "starred": true, "draft": false, "delivery_status": "received",
        "reply_to_uuid": null, "attachment_urns": [format!("urn:file:{id}")],
        "payload": { "kind": "multipart", "parts": parts }
    })
}

/// Проверяет независимые входы, штатное чтение и продолжение без повторного GET тела каждой строки.
#[tokio::test]
async fn reads_mailboxes_folders_pages_and_details_in_their_sessions() {
    let text = message(
        FIRST,
        Some(ACCOUNT),
        json!([
            {"kind": "html", "content": "<p>Альтернатива</p>"},
            {"kind": "text", "content": "Сначала текст.\nВторая строка."}
        ]),
    );
    let html_content = format!(
        r#"<title>Заголовок окна</title><p>Письмо &amp; <b>текст</b></p><script>show('script')</script><style>body{{ color: red }}</style><div hidden>скрытый текст</div><p><a href="javascript:alert(1)">Ссылка</a><img src="https://tracker.invalid/"><br>До завтра</p><!--{}--><p>Конец длинного письма</p>"#,
        "λ".repeat(9000),
    );
    let html = message(
        NATIVE,
        None,
        json!([
            {"kind": "text", "content": " \n "},
            {"kind": "html", "content": html_content}
        ]),
    );
    let query = format!("mail/messages/?folder_uuid={INBOX}&read=false&starred=true&page_limit=2");
    let native_query = "mail/messages/?q=external_account_uuid+%3D+null&read=false&page_limit=1";
    let mailbox_query = format!("mail/messages/?external_account_uuid={ACCOUNT}&page_limit=2");
    let server = Server::start(vec![
        Step::get(A, "external_accounts/", json!([
            {"uuid": ACCOUNT, "project_id": "project", "provider": "imap_smtp", "capabilities": ["mail"],
             "disabled": false, "status": "active", "settings": {"email": "mail@example.org"}},
            {"uuid": DISABLED, "project_id": "project", "provider": "imap_smtp", "capabilities": ["mail", "other"],
             "disabled": true, "status": "error", "error_description": "сбой сервера"},
            {"uuid": Uuid::from_u128(12), "project_id": "project", "provider": "caldav",
             "capabilities": ["calendar"], "disabled": false, "status": "syncing"}
        ])),
        Step::get(B, "external_accounts/", json!([])),
        Step::get(A, "mail/folders/", json!([
            {"uuid": INBOX, "project_id": "project", "external_account_uuid": ACCOUNT,
             "name": "Входящие", "kind": "inbox", "unread_count": 9},
            {"uuid": LOCAL, "project_id": "project", "name": "Пустая", "kind": "custom", "unread_count": 0}
        ])),
        Step::get(A, query.clone(), json!([
            message(SECOND, Some(ACCOUNT), json!([])), text.clone()
        ])).marker(FIRST),
        Step::get(A, format!("{query}&page_marker={FIRST}"), json!([message(THIRD, Some(ACCOUNT), json!([]))])),
        Step::get(A, format!("mail/messages/?folder_uuid={LOCAL}&page_limit=2"), json!([])),
        Step::get(B, native_query, json!([html.clone()])).marker(NATIVE),
        Step::get(B, format!("{native_query}&page_marker={NATIVE}"), json!([])),
        Step::get(A, mailbox_query, json!([text.clone()])),
        Step::get(A, format!("mail/messages/{FIRST}"), text),
        Step::get(B, format!("mail/messages/{NATIVE}"), html),
    ]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (a, a_generation) = server.login(&fixture, A);
    let (b, b_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    let accounts = client.list_mailboxes(&a, a_generation).await.unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0].address.as_deref(), Some("mail@example.org"));
    assert_eq!(accounts[0].status, MailboxStatus::Active);
    assert_eq!(accounts[1].status, MailboxStatus::Error);
    assert!(accounts[1].disabled);
    assert_eq!(
        accounts[1].error_description.as_deref(),
        Some("сбой сервера")
    );
    assert!(
        client
            .list_mailboxes(&b, b_generation)
            .await
            .unwrap()
            .is_empty()
    );
    let folders = client.list_folders(&a, a_generation).await.unwrap();
    assert_eq!(folders[0].kind, FolderKind::Inbox);
    assert_eq!(folders[0].mailbox_id, Some(ACCOUNT));
    assert_eq!(folders[0].unread_count, 9);
    assert_eq!(folders[1].mailbox_id, None);
    assert_eq!(folders[1].id, LOCAL);

    let limit = NonZeroU32::new(2).unwrap();
    let query = MessageQuery {
        scope: MessageScope::Folder(INBOX),
        read: Some(false),
        starred: Some(true),
    };
    let page = client
        .list_messages(&a, a_generation, query, limit, None)
        .await
        .unwrap();
    let ids: Vec<_> = page.messages.iter().map(|message| message.id).collect();
    assert_eq!(ids, [SECOND, FIRST]);
    assert!(page.messages[0].preview.is_empty());
    assert_eq!(page.messages[1].preview, "Сначала текст. Вторая строка.");
    let next = page.next.unwrap();
    assert_eq!(
        client
            .list_messages(&b, b_generation, query, limit, Some(&next))
            .await,
        Err(MailError::InvalidPageMarker),
    );
    let unfiltered = MessageQuery {
        read: None,
        starred: None,
        ..query
    };
    assert_eq!(
        client
            .list_messages(&a, a_generation, unfiltered, limit, Some(&next))
            .await,
        Err(MailError::InvalidPageMarker),
    );
    let tail = client
        .list_messages(&a, a_generation, query, limit, Some(&next))
        .await
        .unwrap();
    assert_eq!(tail.messages.len(), 1);
    assert_eq!(tail.messages[0].id, THIRD);
    assert!(tail.next.is_none());
    let empty = MessageQuery {
        scope: MessageScope::Folder(LOCAL),
        ..unfiltered
    };
    assert!(
        client
            .list_messages(&a, a_generation, empty, limit, None)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
    let native = MessageQuery {
        scope: MessageScope::WorkspaceOnly,
        starred: None,
        ..query
    };
    let single = NonZeroU32::new(1).unwrap();
    let page = client
        .list_messages(&b, b_generation, native, single, None)
        .await
        .unwrap();
    assert_eq!(page.messages[0].preview, "Письмо & текст Ссылка До завтра");
    assert_eq!(page.messages[0].mailbox_id, None);
    let end = client
        .list_messages(&b, b_generation, native, single, page.next.as_ref())
        .await
        .unwrap();
    assert!(end.messages.is_empty());
    assert!(end.next.is_none());
    let mailbox = MessageQuery {
        scope: MessageScope::Mailbox(ACCOUNT),
        ..unfiltered
    };
    let page = client
        .list_messages(&a, a_generation, mailbox, limit, None)
        .await
        .unwrap();
    assert_eq!(page.messages[0].mailbox_id, Some(ACCOUNT));

    let text = client.get_message(&a, a_generation, FIRST).await.unwrap();
    assert_eq!(text.body, "Сначала текст.\nВторая строка.");
    assert_eq!(text.summary.delivery_status, DeliveryStatus::Received);
    assert!(!text.summary.read);
    assert_eq!(text.cc_addresses, ["cc@example.org"]);
    assert_eq!(text.summary.attachment_urns, [format!("urn:file:{FIRST}")]);
    let html = client.get_message(&b, b_generation, NATIVE).await.unwrap();
    assert_eq!(
        html.body,
        "Письмо & текст\nСсылка\nДо завтра\nКонец длинного письма"
    );
    server.verify().await;
}

/// Различает отказы и неподходящие ответы, включая попытку перенаправления запроса.
#[tokio::test]
async fn reports_http_failures_and_rejects_wrong_records() {
    let path = format!("mail/messages/{FIRST}");
    let cases = [
        (401, MailError::Unauthorized),
        (403, MailError::Forbidden),
        (404, MailError::NotFound),
        (503, MailError::Temporary),
        (429, MailError::Temporary),
        (302, MailError::InvalidResponse),
    ];
    let mut steps: Vec<_> = cases
        .iter()
        .map(|(status, _)| {
            let mut step = Step::get(
                A,
                path.clone(),
                json!({"error": "ошибка тестового сервера"}),
            );
            step.status = *status;
            if *status == 302 {
                step.headers = "Location: /do-not-follow\r\n".to_owned();
            }
            step
        })
        .collect();
    let mut invalid = Step::get(A, path.clone(), json!(null));
    invalid.body = "{".to_owned();
    steps.push(invalid);
    steps.push(Step::get(
        A,
        path.clone(),
        message(SECOND, Some(ACCOUNT), json!([])),
    ));
    let mut foreign = message(FIRST, Some(ACCOUNT), json!([]));
    foreign["project_id"] = json!("foreign");
    steps.push(Step::get(A, path.clone(), foreign));
    steps.push(Step::get(A, path, message(FIRST, Some(ACCOUNT), json!([]))));
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (a, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for (_, error) in cases {
        assert_eq!(client.get_message(&a, generation, FIRST).await, Err(error));
    }
    for _ in 0..3 {
        assert_eq!(
            client.get_message(&a, generation, FIRST).await,
            Err(MailError::InvalidResponse)
        );
    }
    assert_eq!(
        client
            .get_message(&a, generation, FIRST)
            .await
            .unwrap()
            .body,
        ""
    );
    server.verify().await;
}

/// Проверяет, что после повторного входа ни результат, ни ошибка старого запроса не выдаются.
#[tokio::test]
async fn discards_late_success_and_failure_from_a_previous_login() {
    for status in [200, 403] {
        let (ready, waiting) = oneshot::channel();
        let (resume, pause) = oneshot::channel();
        let path = format!("mail/messages/{FIRST}");
        let data = message(FIRST, Some(ACCOUNT), json!([]));
        let mut late = Step::get(A, path.clone(), data.clone());
        late.status = status;
        late.pause = Some((ready, pause));
        let server = Server::start(vec![late, Step::get(A, path, data)]).await;
        let fixture = Fixture::new(|_, _| unreachable!());
        let (a, generation) = server.login(&fixture, A);
        let client = server.client(&fixture);
        let pending = {
            let client = client.clone();
            let a = a.clone();
            tokio::spawn(async move { client.get_message(&a, generation, FIRST).await })
        };
        timeout(TIMEOUT, waiting)
            .await
            .expect("запрос старой сессии не пришёл")
            .unwrap();
        fixture.auth.logout_generation(&a, generation).unwrap();
        let (new_a, new_generation) = server.login(&fixture, A);
        assert_eq!(a, new_a);
        assert_ne!(generation, new_generation);
        resume.send(()).unwrap();
        let expired = Err(MailError::Auth(AuthError::SessionUnavailable));
        assert_eq!(
            timeout(TIMEOUT, pending)
                .await
                .expect("почта не завершила запрос старой сессии")
                .unwrap(),
            expired
        );
        assert_eq!(client.get_message(&a, generation, FIRST).await, expired);
        assert_eq!(
            client
                .get_message(&new_a, new_generation, FIRST)
                .await
                .unwrap()
                .summary
                .id,
            FIRST
        );
        server.verify().await;
    }
}

/// Проверяет фильтр исходящих и запрет продолжения обычной выборкой.
#[tokio::test]
async fn outgoing_pages_keep_mailbox_and_delivery_filter() {
    let mut queued = message(FIRST, Some(ACCOUNT), json!([]));
    queued["delivery_status"] = json!("queued");
    let query = format!(
        "mail/messages/?external_account_uuid={ACCOUNT}&q=delivery_status+%3D+%22queued%22+OR+delivery_status+%3D+%22failed%22&page_limit=1"
    );
    let server = Server::start(vec![
        Step::get(A, query.clone(), json!([queued])).marker(FIRST),
        Step::get(A, format!("{query}&page_marker={FIRST}"), json!([])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let limit = NonZeroU32::new(1).unwrap();
    let page = client
        .list_outgoing_messages(&owner, generation, ACCOUNT, limit, None)
        .await
        .unwrap();
    assert_eq!(page.messages[0].delivery_status, DeliveryStatus::Queued);
    let marker = page.next.unwrap();
    let ordinary = MessageQuery {
        scope: MessageScope::Mailbox(ACCOUNT),
        read: None,
        starred: None,
    };
    assert_eq!(
        client
            .list_messages(&owner, generation, ordinary, limit, Some(&marker))
            .await,
        Err(MailError::InvalidPageMarker)
    );
    assert!(
        client
            .list_outgoing_messages(&owner, generation, ACCOUNT, limit, Some(&marker))
            .await
            .unwrap()
            .messages
            .is_empty()
    );
}

/// Проверяет, что резерв отправки сохраняется между открытиями базы и разделён по ящикам.
#[test]
fn mail_send_reservation_survives_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mail.sqlite3");
    let owner = OwnerContext {
        account_id: workspace_core::context::AccountId("account".into()),
        server: "https://example.org".into(),
        organization_id: "organization".into(),
        project_id: "project".into(),
        user_id: "user".into(),
    };
    {
        let storage = workspace_core::storage::Storage::open(&path).unwrap();
        assert!(storage.reserve_mail_send(&owner, ACCOUNT, FIRST).unwrap());
        assert!(!storage.reserve_mail_send(&owner, ACCOUNT, FIRST).unwrap());
    }
    let storage = workspace_core::storage::Storage::open(path).unwrap();
    assert!(storage.mail_send_pending(&owner, ACCOUNT, FIRST).unwrap());
    assert!(!storage.mail_send_pending(&owner, DISABLED, FIRST).unwrap());
    storage.finish_mail_send(&owner, ACCOUNT, FIRST).unwrap();
    assert!(!storage.mail_send_pending(&owner, ACCOUNT, FIRST).unwrap());
}
