//! Проверяет подключение Zulip через HTTPS и последующее состояние из журнала Workspace.
//! Локальный сервер управляет ответом POST, моментом фиксации и результатом сверки после обрыва.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

use futures::SinkExt;
use reqwest::Url;
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message as Frame;
use uuid::Uuid;
use workspace_core::{
    auth::Auth,
    context::{OwnerContext, SessionGeneration},
    messenger::{
        MessengerSource, SOURCE_ID,
        external_accounts::{
            ConnectZulip, ExternalAccountStatus, ZulipConnectError, ZulipConnectReceipt,
            ZulipConnectState,
        },
    },
    runtime::Runtime,
    storage::Storage,
    sync::Sync,
};

use super::{
    super::{
        MemoryStores,
        catalog_revocation::{A, PROJECT, TestIam},
    },
    CA, HistoryApi, HttpsSocket, serve, upgrade,
};

const POST_PATH: &str = "/api/workspace/v1/external_accounts/";
const LIST_PATH: &str = "/api/workspace/v1/messenger/external_accounts/";
const EPOCH: &str = "zulip-connect";
const B: &str = "00000000-0000-0000-0000-000000000003";
const PROVIDER: Uuid = Uuid::from_u128(17);
const REBOUND: Uuid = Uuid::from_u128(18);
const ZULIP_SERVER: &str = "https://zulip.example:9443/team";
const ZULIP_ORIGIN: &str = "https://zulip.example:9443";
const EMAIL: &str = "user@zulip.example";
const TEST_KEY: &str = "test-key-not-for-storage";
const DEADLINE: Duration = Duration::from_secs(8);

/// Выбирает ответ Workspace и задаёт видимость записи в точечном GET.
#[derive(Clone, Copy)]
enum Reply {
    Accepted,      // Запись создана и возвращена в ответе 201.
    Held,          // Сервер ждёт разрешения вернуть уже созданную запись.
    Rejected(u16), // Сервер возвращает указанный статус до создания записи.
    LostBefore,    // Соединение закрывается до фиксации записи.
    LostAfter,     // Ответ потерян после фиксации, строка доступна точечному GET.
    Malformed,     // Запись появится позже, ответ 201 содержит неполный JSON.
    Oversized,     // Запись появится позже, тело 201 превышает лимит и идёт кусками.
}

/// Хранит UUID из запроса и актуальное состояние публичной строки.
struct Account {
    id: Uuid,             // Текущий UUID. После повторной привязки он может поменяться.
    status: &'static str, // Статус, возвращаемый публичными GET.
}

/// Эмулирует Workspace и считает вызовы, чтобы отличить сверку от повтора команды.
pub(super) struct Api {
    reply: Reply,                       // Как завершается единственный ожидаемый POST.
    attempts: AtomicUsize,              // Сколько POST получил сервер.
    preflight_gets: AtomicUsize,        // Сколько GET проверили право чтения перед созданием.
    preflight_status: AtomicU16, // HTTP-статус проверки чтения, независимо от результата POST.
    exact_gets: AtomicUsize,     // Сколько GET прочитали указанный UUID.
    filtered_gets: AtomicUsize,  // Сколько GET сверили переданный провайдер.
    ordinary_gets: AtomicUsize,  // Сколько GET запросили штатный список панели.
    submitted: Mutex<Option<Uuid>>, // UUID попытки, присланный клиентом до потери ответа.
    account: Mutex<Option<Account>>, // Запись Workspace после фиксации POST.
    visible: AtomicBool,         // Разрешено возвращать зафиксированную запись.
    post_received: Notify,       // Workspace прочитал единственный POST.
    release_post: Notify,        // Тест разрешает вернуть подготовленный ответ.
    socket_open: Notify,         // WebSocket принимает последующие статусы.
    status_updates: watch::Sender<u64>, // Последняя версия журнала для тестового сокета.
}

impl Api {
    /// Создаёт Workspace без записи Zulip и без прочитанных страниц.
    fn new(reply: Reply) -> Self {
        Self {
            reply,
            attempts: AtomicUsize::new(0),
            preflight_gets: AtomicUsize::new(0),
            preflight_status: AtomicU16::new(200),
            exact_gets: AtomicUsize::new(0),
            filtered_gets: AtomicUsize::new(0),
            ordinary_gets: AtomicUsize::new(0),
            submitted: Mutex::new(None),
            account: Mutex::new(None),
            visible: AtomicBool::new(!matches!(reply, Reply::Malformed | Reply::Oversized)),
            post_received: Notify::new(),
            release_post: Notify::new(),
            socket_open: Notify::new(),
            status_updates: watch::channel(0).0,
        }
    }

    /// Обрабатывает раздел подключений и минимальные запросы штатного Runtime.
    pub(super) async fn reply(
        &self,
        socket: HttpsSocket,
        request: Url,
        method: &str,
        headers: &str,
    ) {
        let path = request.path();
        if path.ends_with("/events/ws") {
            assert!(headers.contains(&format!("bearer.{A}")));
            self.socket(socket, headers).await;
            return;
        }
        assert!(headers.contains(&format!("authorization: Bearer {A}")));
        if method == "POST" {
            assert_eq!(path, POST_PATH);
            self.create(socket, headers).await;
            return;
        }
        assert_eq!(method, "GET");
        if path == POST_PATH || path == LIST_PATH {
            let query: std::collections::HashMap<_, _> = request.query_pairs().collect();
            assert_eq!(query["provider"], "zulip");
            let limit = query["page_limit"].parse::<usize>().unwrap();
            assert!((1..=50).contains(&limit));
            assert!(!query.contains_key("page_marker"));
            if let Some(provider) = query.get("provider_uuid") {
                assert_eq!(provider.as_ref(), PROVIDER.to_string());
                self.filtered_gets.fetch_add(1, SeqCst);
            } else if path == POST_PATH {
                assert_eq!(query.len(), 2);
                assert_eq!(limit, 1);
                self.preflight_gets.fetch_add(1, SeqCst);
                let status = self.preflight_status.load(SeqCst);
                if status != 200 {
                    respond(socket, &format!("{status} Read unavailable"), "{}").await;
                    return;
                }
            } else {
                assert_eq!(path, LIST_PATH);
                assert_eq!(limit, 50);
                self.ordinary_gets.fetch_add(1, SeqCst);
            }
            let rows = self.row_if(|_| true).into_iter().collect::<Vec<_>>();
            respond(socket, "200 OK", &json!(rows).to_string()).await;
            return;
        }
        if let Some(id) = path.strip_prefix(POST_PATH) {
            self.exact_gets.fetch_add(1, SeqCst);
            let id = Uuid::parse_str(id).unwrap();
            if let Some(row) = self.row_if(|account| account.id == id) {
                respond(socket, "200 OK", &row.to_string()).await;
            } else {
                respond(socket, "404 Not Found", "{}").await;
            }
            return;
        }
        let body = if path.ends_with("/epoch/") {
            json!({"epoch_version":0,"epoch_generation":EPOCH})
        } else if path.ends_with(&format!("/folders/{}", Uuid::nil())) {
            all_chats()
        } else if path.ends_with("/folders/") {
            json!([all_chats()])
        } else if path.ends_with("/events/")
            || path.ends_with("/streams/")
            || path.ends_with("/stream_topics/")
        {
            json!([])
        } else {
            panic!("неожиданный маршрут: {path}");
        };
        respond(socket, "200 OK", &body.to_string()).await;
    }

    /// Разбирает настоящий JSON команды и имитирует сбой по разные стороны фиксации.
    async fn create(&self, mut socket: HttpsSocket, headers: &str) {
        assert!(self.preflight_gets.load(SeqCst) > 0);
        self.attempts.fetch_add(1, SeqCst);
        let length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        assert!((1..=4096).contains(&length));
        let mut bytes = vec![0; length];
        socket.read_exact(&mut bytes).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let id = Uuid::parse_str(body["uuid"].as_str().unwrap()).unwrap();
        assert!(!id.is_nil());
        assert_eq!(
            body,
            json!({"uuid":id,"provider":"zulip","settings":{
                "server_url":ZULIP_SERVER,"email":EMAIL,"api_key":TEST_KEY
            }})
        );
        *self.submitted.lock().unwrap() = Some(id);
        match self.reply {
            Reply::Rejected(code) => {
                respond(socket, &format!("{code} Rejected"), "{}").await;
                return;
            }
            Reply::LostBefore => return,
            _ => {}
        }
        *self.account.lock().unwrap() = Some(Account { id, status: "new" });
        match self.reply {
            Reply::Accepted | Reply::Held => {
                if matches!(self.reply, Reply::Held) {
                    self.post_received.notify_one();
                    self.release_post.notified().await;
                }
                respond(socket, "201 Created", &row(id, "new").to_string()).await;
            }
            Reply::LostAfter => {}
            Reply::Malformed => respond(socket, "201 Created", "{").await,
            Reply::Oversized => respond_oversized(socket, id).await,
            Reply::Rejected(_) | Reply::LostBefore => unreachable!(),
        }
    }

    /// Возвращает безопасный снимок, если запись видима и подходит текущему GET.
    fn row_if(&self, predicate: impl Fn(&Account) -> bool) -> Option<Value> {
        if !self.visible.load(SeqCst) {
            return None;
        }
        self.account
            .lock()
            .unwrap()
            .as_ref()
            .filter(|account| predicate(account))
            .map(|account| row(account.id, account.status))
    }

    /// Переносит запись на прежний UUID и оставляет её доступной по фильтру провайдера.
    fn rebind(&self) {
        let mut account = self.account.lock().unwrap();
        let row = account.as_mut().unwrap();
        row.id = REBOUND;
        row.status = "active";
    }

    /// Меняет снимок и выпускает событие, как это делает серверный worker.
    fn advance(&self, version: u64, status: &'static str) {
        self.account.lock().unwrap().as_mut().unwrap().status = status;
        self.status_updates.send_replace(version);
    }

    /// Сообщает о готовности и выдаёт новые статусы с курсором штатному Runtime.
    async fn socket(&self, socket: HttpsSocket, headers: &str) {
        let mut updates = self.status_updates.subscribe();
        let mut socket = upgrade(socket, headers).await;
        socket
            .send(Frame::text(
                json!({
                    "type":"ready","epoch_generation":EPOCH,"epoch_version":0
                })
                .to_string(),
            ))
            .await
            .unwrap();
        self.socket_open.notify_one();
        while updates.changed().await.is_ok() {
            let version = *updates.borrow_and_update();
            let snapshot = self.row_if(|_| true).unwrap();
            let id = &snapshot["uuid"];
            let event = json!({
                "schema_version":1,"uuid":Uuid::from_u128(100 + u128::from(version)),
                "epoch_version":version,"epoch_generation":EPOCH,"project_id":PROJECT,
                "user_uuid":A,"object_type":"external_account","action":"updated",
                "payload":{"kind":"external_account.updated","uuid":id,"snapshot":{
                    "uuid":id,"provider":"zulip","project_id":PROJECT,"status":snapshot["status"]
                }}
            });
            if socket.send(Frame::text(event.to_string())).await.is_err() {
                break;
            }
        }
    }
}

/// Формирует снимок Workspace с публичным именем и безопасными настройками.
fn row(id: Uuid, status: &str) -> Value {
    json!({
        "uuid":id,"project_id":PROJECT,"provider":"zulip","provider_uuid":PROVIDER,
        "status":status,"disabled":false,"settings":{"server_url":ZULIP_SERVER,"label":"Команда"}
    })
}

/// Возвращает системную папку, необходимую после кадра готовности.
fn all_chats() -> Value {
    json!({
        "uuid":Uuid::nil(),"title":"Все чаты","system_type":"all","project_id":PROJECT,
        "folder_items":[],"unread_count":0,"created_at":"2026-01-01T00:00:00Z",
        "updated_at":"2026-01-01T00:00:00Z"
    })
}

/// Возвращает обычный HTTP-ответ и завершает соединение.
async fn respond(mut socket: HttpsSocket, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.get_mut().write_all(response.as_bytes()).await;
    let _ = socket.get_mut().shutdown().await;
}

/// Посылает ответ 201 без Content-Length, чтобы проверить ограничение читаемых байтов.
async fn respond_oversized(mut socket: HttpsSocket, id: Uuid) {
    let wire = socket.get_mut();
    wire.write_all(
        b"HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
    )
    .await
    .unwrap();
    let mut prefix = row(id, "new").to_string();
    prefix.pop();
    prefix.push_str(",\"padding\":\"");
    let padding = "x".repeat(32 * 1024);
    for chunk in std::iter::once(prefix.as_str())
        .chain(std::iter::repeat_n(padding.as_str(), 10))
        .chain(std::iter::once("\"}"))
    {
        let frame = format!("{:x}\r\n{chunk}\r\n", chunk.len());
        if wire.write_all(frame.as_bytes()).await.is_err() {
            return;
        }
    }
    let _ = wire.write_all(b"0\r\n\r\n").await;
    let _ = wire.shutdown().await;
}

/// Хранит временный профиль, локальный сервер и авторизацию двух тестовых входов.
struct Scenario {
    api: Arc<Api>,                        // Состояние сервера и счётчики вызовов.
    server: String,                       // HTTPS-адрес Workspace этого теста.
    auth: Auth,                           // Авторизация первоначального процесса.
    stores: Arc<MemoryStores>,            // Записи IAM, которые доступны следующему процессу.
    owner: OwnerContext,                  // Первый вход, которому принадлежит попытка.
    profile: tempfile::TempDir,           // Каталог локальной SQLite, общий для перезапуска.
    network: tokio::task::JoinHandle<()>, // Принимающая задача, останавливается после теста.
}

impl Scenario {
    /// Запускает повторно используемый TLS-транспорт и создаёт действующий вход A.
    async fn new(reply: Reply) -> Self {
        let api = Arc::new(Api::new(reply));
        let (server, network) = serve(Arc::new(HistoryApi {
            external_connect: Some(api.clone()),
            ..HistoryApi::default()
        }))
        .await;
        let stores = Arc::new(MemoryStores::default());
        let auth = new_auth(&stores);
        let owner = login(&auth, &server, A);
        Self {
            api,
            server,
            auth,
            stores,
            owner,
            profile: tempfile::tempdir().unwrap(),
            network,
        }
    }

    /// Открывает тот же файл с новым соединением SQLite и указанной авторизацией.
    fn sync(&self, auth: &Auth) -> Arc<Sync> {
        let storage = Arc::new(Storage::open(self.profile.path().join("connect.sqlite")).unwrap());
        Arc::new(Sync::new(auth.clone(), storage))
    }

    /// Проверяет, что запись попытки не сохранила API-ключ в SQLite.
    fn assert_no_secret_in_profile(&self) {
        let bytes = std::fs::read(self.profile.path().join("connect.sqlite")).unwrap();
        assert!(
            !bytes
                .windows(TEST_KEY.len())
                .any(|part| part == TEST_KEY.as_bytes())
        );
    }

    /// Считывает записанный в POST UUID, включая случай без ответа сервера.
    fn submitted(&self) -> Uuid {
        self.api.submitted.lock().unwrap().unwrap()
    }
}

impl Drop for Scenario {
    /// Останавливает локальный HTTPS/WSS после выхода из теста.
    fn drop(&mut self) {
        self.network.abort();
    }
}

/// Создаёт авторизацию, повторно использующую токены тестового IAM.
fn new_auth(stores: &Arc<MemoryStores>) -> Auth {
    Auth::new(Arc::new(TestIam), stores.clone(), stores.clone())
}

/// Входит одним из тестовых пользователей в заданный проект.
fn login(auth: &Auth, server: &str, user: &str) -> OwnerContext {
    let login = auth
        .begin_login(server, user, "test-password", None)
        .unwrap();
    auth.complete_login(login.id, PROJECT).unwrap()
}

/// Возвращает поколение подтверждённого входа в текущем процессе.
fn generation(auth: &Auth, owner: &OwnerContext) -> SessionGeneration {
    auth.snapshot()
        .into_iter()
        .find(|row| row.context == *owner)
        .unwrap()
        .generation
}

/// Собирает Zulip-форму для одного POST.
fn credentials() -> ConnectZulip {
    ConnectZulip::new(ZULIP_SERVER.into(), EMAIL.into(), TEST_KEY.into()).unwrap()
}

/// Создаёт HTTP-клиент, доверяющий сертификату локального Workspace.
fn source() -> MessengerSource {
    MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref()).unwrap()
}

/// Отправляет форму через публичную команду и ограничивает ожидание для локального теста.
async fn connect(
    source: &MessengerSource,
    sync: &Arc<Sync>,
    owner: &OwnerContext,
    generation: SessionGeneration,
) -> Result<ZulipConnectReceipt, ZulipConnectError> {
    timeout(
        DEADLINE,
        source.connect_zulip(sync, owner, generation, credentials()),
    )
    .await
    .expect("POST Zulip или начальная сверка не завершились")
}

/// Проверяет, что 201 показывает принятую запись, а syncing и active приходят после WSS.
#[tokio::test]
async fn zulip_connect_reads_created_record_and_follows_socket_status() {
    let scenario = Scenario::new(Reply::Accepted).await;
    let sync = scenario.sync(&scenario.auth);
    let owner = &scenario.owner;
    let generation = generation(&scenario.auth, owner);
    let source = Arc::new(source());
    let receipt = connect(&source, &sync, owner, generation).await.unwrap();
    assert!(matches!(receipt.state, ZulipConnectState::Accepted));
    assert_eq!(receipt.submitted_id, scenario.submitted());
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.exact_gets.load(SeqCst), 0);
    let page = source
        .external_accounts_page(&scenario.auth, owner, generation, None)
        .await
        .unwrap();
    assert_eq!(page.accounts[0].status, ExternalAccountStatus::New);
    assert_eq!(page.accounts[0].id, receipt.submitted_id);
    assert_eq!(page.accounts[0].origin.as_deref(), Some(ZULIP_ORIGIN));
    assert_eq!(page.accounts[0].label.as_deref(), Some("Команда"));

    let mut changes = sync.subscribe_external_accounts(owner, generation).unwrap();
    let (stop, stopped) = oneshot::channel();
    let runtime = Runtime::new(sync.clone(), vec![source.clone()]).unwrap();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));
    timeout(DEADLINE, scenario.api.socket_open.notified())
        .await
        .unwrap();
    for (version, fixture_status, expected) in [
        (1, "syncing", ExternalAccountStatus::Syncing),
        (2, "active", ExternalAccountStatus::Active),
    ] {
        scenario.api.advance(version, fixture_status);
        timeout(DEADLINE, async {
            loop {
                changes.changed().await.unwrap();
                if sync
                    .cursor(owner, SOURCE_ID)
                    .unwrap()
                    .unwrap()
                    .epoch_version
                    == version
                {
                    break;
                }
            }
        })
        .await
        .expect("Runtime не сохранил курсор изменения Zulip");
        let page = source
            .external_accounts_page(&scenario.auth, owner, generation, None)
            .await
            .unwrap();
        assert_eq!(page.accounts[0].status, expected);
        assert!(page.next_page_marker.is_none());
    }
    assert_eq!(scenario.api.attempts.load(SeqCst), 1);
    assert_eq!(scenario.api.ordinary_gets.load(SeqCst), 3);
    stop.send(()).unwrap();
    timeout(DEADLINE, worker).await.unwrap().unwrap().unwrap();
    scenario.assert_no_secret_in_profile();
}

/// Проверяет различие запрета создания, отсутствующей операции и отклонённых данных.
#[tokio::test]
async fn zulip_connect_reports_definitive_http_rejection_without_sweep() {
    for code in [400, 403, 501] {
        let scenario = Scenario::new(Reply::Rejected(code)).await;
        let sync = scenario.sync(&scenario.auth);
        let source = source();
        let owner = &scenario.owner;
        let generation = generation(&scenario.auth, owner);
        let outcome = connect(&source, &sync, owner, generation).await;
        assert!(match code {
            400 => matches!(outcome, Err(ZulipConnectError::Rejected(400))),
            403 => matches!(outcome, Err(ZulipConnectError::Forbidden)),
            _ => matches!(outcome, Err(ZulipConnectError::Unsupported)),
        });
        assert!(
            source
                .zulip_connection_attempt(&sync, owner, generation)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(scenario.api.attempts.load(SeqCst), 1);
        assert_eq!(scenario.api.exact_gets.load(SeqCst), 0);
    }
}

/// Проверяет, что возможность создать запись не заменяет право прочитать её после обрыва.
#[tokio::test]
async fn zulip_connect_requires_read_permission_before_post() {
    let scenario = Scenario::new(Reply::Accepted).await;
    scenario.api.preflight_status.store(403, SeqCst);
    let owner = &scenario.owner;
    let generation = generation(&scenario.auth, owner);
    let sync = scenario.sync(&scenario.auth);
    let source = source();

    let outcome = connect(&source, &sync, owner, generation).await;
    assert!(matches!(outcome, Err(ZulipConnectError::Forbidden)));
    assert!(
        source
            .zulip_connection_attempt(&sync, owner, generation)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.attempts.load(SeqCst), 0);
    assert_eq!(scenario.api.exact_gets.load(SeqCst), 0);
}

/// Оставляет возможность явно повторить действие после временного сбоя чтения до отправки POST.
#[tokio::test]
async fn zulip_connect_can_retry_after_temporary_read_failure_before_post() {
    let scenario = Scenario::new(Reply::Accepted).await;
    scenario.api.preflight_status.store(503, SeqCst);
    let owner = &scenario.owner;
    let generation = generation(&scenario.auth, owner);
    let sync = scenario.sync(&scenario.auth);
    let source = source();

    let outcome = connect(&source, &sync, owner, generation).await;
    assert!(matches!(outcome, Err(ZulipConnectError::Temporary)));
    assert!(
        source
            .zulip_connection_attempt(&sync, owner, generation)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.attempts.load(SeqCst), 0);
    assert_eq!(scenario.api.exact_gets.load(SeqCst), 0);

    scenario.api.preflight_status.store(200, SeqCst);
    let receipt = connect(&source, &sync, owner, generation).await.unwrap();
    assert!(matches!(receipt.state, ZulipConnectState::Accepted));
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 2);
    assert_eq!(scenario.api.attempts.load(SeqCst), 1);
}

/// Удерживает ответ первого POST и проверяет, что повторное действие не отправляет второй.
#[tokio::test]
async fn zulip_connect_keeps_only_one_request_in_flight() {
    let scenario = Scenario::new(Reply::Held).await;
    let owner = scenario.owner.clone();
    let sync = scenario.sync(&scenario.auth);
    let generation = generation(&scenario.auth, &owner);
    let source = Arc::new(source());
    let worker = tokio::spawn({
        let source = source.clone();
        let sync = sync.clone();
        let owner = owner.clone();
        async move { connect(&source, &sync, &owner, generation).await }
    });
    timeout(DEADLINE, scenario.api.post_received.notified())
        .await
        .unwrap();
    let second = connect(&source, &sync, &owner, generation).await;
    assert!(matches!(second, Err(ZulipConnectError::Busy)));
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.attempts.load(SeqCst), 1);
    scenario.api.release_post.notify_one();
    let receipt = timeout(DEADLINE, worker).await.unwrap().unwrap().unwrap();
    assert_eq!(receipt.submitted_id, scenario.submitted());
    assert!(matches!(receipt.state, ZulipConnectState::Accepted));
}

/// Отклоняет запоздавший 201 после выхода и позволяет новому поколению сверить результат.
#[tokio::test]
async fn zulip_connect_fences_late_created_response_after_logout() {
    let scenario = Scenario::new(Reply::Held).await;
    let owner = scenario.owner.clone();
    let sync = scenario.sync(&scenario.auth);
    let old_generation = generation(&scenario.auth, &owner);
    let source = Arc::new(source());
    let worker = tokio::spawn({
        let source = source.clone();
        let sync = sync.clone();
        let owner = owner.clone();
        async move { connect(&source, &sync, &owner, old_generation).await }
    });
    timeout(DEADLINE, scenario.api.post_received.notified())
        .await
        .unwrap();

    scenario.auth.logout(&owner.account_id).unwrap();
    let fresh = login(&scenario.auth, &scenario.server, A);
    assert_eq!(fresh, owner);
    let fresh_generation = generation(&scenario.auth, &fresh);
    assert_ne!(fresh_generation, old_generation);
    scenario.api.release_post.notify_one();
    let late = timeout(DEADLINE, worker).await.unwrap().unwrap();
    assert!(matches!(late, Err(ZulipConnectError::Auth(_))));

    let stored = source
        .zulip_connection_attempt(&sync, &fresh, fresh_generation)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(stored.state, ZulipConnectState::Unknown));
    let checked = source
        .check_zulip_connection(&sync, &fresh, fresh_generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checked.submitted_id, stored.submitted_id);
    assert!(matches!(checked.state, ZulipConnectState::Accepted));
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.attempts.load(SeqCst), 1);
    assert_eq!(scenario.api.exact_gets.load(SeqCst), 1);
}

/// Проверяет запись после потери HTTP-ответа и запрет повтора при неопределённом исходе.
#[tokio::test]
async fn zulip_connect_recovers_after_lost_response_and_keeps_unknown_before_commit() {
    for reply in [Reply::LostBefore, Reply::LostAfter, Reply::Rejected(409)] {
        let scenario = Scenario::new(reply).await;
        let sync = scenario.sync(&scenario.auth);
        let source = source();
        let owner = &scenario.owner;
        let generation = generation(&scenario.auth, owner);
        let receipt = connect(&source, &sync, owner, generation).await.unwrap();
        assert_eq!(receipt.submitted_id, scenario.submitted());
        assert_eq!(scenario.api.exact_gets.load(SeqCst), 1);
        if matches!(reply, Reply::LostAfter) {
            assert!(matches!(receipt.state, ZulipConnectState::Accepted));
        } else {
            assert!(matches!(receipt.state, ZulipConnectState::Unknown));
            let repeated = connect(&source, &sync, owner, generation).await.unwrap();
            assert_eq!(repeated.submitted_id, receipt.submitted_id);
            assert!(matches!(repeated.state, ZulipConnectState::Unknown));
        }
        assert_eq!(scenario.api.attempts.load(SeqCst), 1);
        assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
        assert_eq!(scenario.api.filtered_gets.load(SeqCst), 0);
    }
}

/// Проверяет неопределённый ответ 201, восстановление из SQLite и изоляцию второго владельца.
#[tokio::test]
async fn zulip_connect_preserves_unknown_after_bad_created_response_and_restart() {
    for reply in [Reply::Malformed, Reply::Oversized] {
        let scenario = Scenario::new(reply).await;
        let owner = &scenario.owner;
        let sync = scenario.sync(&scenario.auth);
        let receipt = connect(&source(), &sync, owner, generation(&scenario.auth, owner))
            .await
            .unwrap();
        assert!(matches!(receipt.state, ZulipConnectState::Unknown));
        assert_eq!(scenario.api.exact_gets.load(SeqCst), 1);
        drop(sync);
        scenario.assert_no_secret_in_profile();

        let auth = new_auth(&scenario.stores);
        auth.restore().await.unwrap();
        let sync = scenario.sync(&auth);
        let source = source();
        let generation_a = generation(&auth, owner);
        let second = login(&auth, &scenario.server, B);
        assert!(
            source
                .zulip_connection_attempt(&sync, &second, generation(&auth, &second))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            source
                .check_zulip_connection(&sync, &second, generation(&auth, &second))
                .await
                .unwrap()
                .is_none()
        );
        let restored = source
            .zulip_connection_attempt(&sync, owner, generation_a)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.submitted_id, receipt.submitted_id);
        assert!(matches!(restored.state, ZulipConnectState::Unknown));
        let repeat = connect(&source, &sync, owner, generation_a).await.unwrap();
        assert_eq!(repeat.submitted_id, receipt.submitted_id);
        assert!(matches!(repeat.state, ZulipConnectState::Unknown));
        assert_eq!(scenario.api.exact_gets.load(SeqCst), 1);
        scenario.api.visible.store(true, SeqCst);
        let confirmed = source
            .check_zulip_connection(&sync, owner, generation_a)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(confirmed.submitted_id, receipt.submitted_id);
        assert!(matches!(confirmed.state, ZulipConnectState::Accepted));
        assert_eq!(scenario.api.exact_gets.load(SeqCst), 2);
        assert_eq!(scenario.api.attempts.load(SeqCst), 1);
        assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    }
}

/// Проверяет ограниченную сверку по provider_uuid после замены UUID при привязке старой записи.
#[tokio::test]
async fn zulip_connect_checks_rebound_record_with_one_filtered_page() {
    let scenario = Scenario::new(Reply::Accepted).await;
    let owner = &scenario.owner;
    let sync = scenario.sync(&scenario.auth);
    let generation = generation(&scenario.auth, owner);
    let source = source();
    let receipt = connect(&source, &sync, owner, generation).await.unwrap();
    scenario.api.rebind();
    let checked = source
        .check_zulip_connection(&sync, owner, generation)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(checked.state, ZulipConnectState::Accepted));
    assert_eq!(checked.submitted_id, receipt.submitted_id);
    assert_eq!(scenario.api.exact_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.filtered_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.preflight_gets.load(SeqCst), 1);
    assert_eq!(scenario.api.ordinary_gets.load(SeqCst), 0);
    assert_eq!(scenario.api.attempts.load(SeqCst), 1);
    let page = source
        .external_accounts_page(&scenario.auth, owner, generation, None)
        .await
        .unwrap();
    assert_eq!(page.accounts[0].id, REBOUND);
    assert_eq!(page.accounts[0].status, ExternalAccountStatus::Active);
}
