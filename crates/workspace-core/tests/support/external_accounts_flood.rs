//! Проверяет фоновые подключения двух аккаунтов во время большого потока журнала.
//! Сначала описан сервер HTTPS и WSS, затем проверка позиции, почты и снимка Zulip.

use std::{
    hint::black_box,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use futures::{SinkExt, StreamExt};
use reqwest::Url;
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, oneshot},
    time::{sleep, timeout},
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message as Frame};
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext, SessionGeneration},
    mail::{MailChangeKind, MailResource},
    messenger::{MessengerSource, SOURCE_ID, external_accounts::ExternalAccountStatus},
    runtime::Runtime,
    storage::{Cursor, Storage},
    sync::{ApplyOutcome, Event, Sync, SyncChange, SyncUpdate},
};

use super::{CA, Fixture, HistoryApi, HttpsSocket, messenger_flood_event, serve, upgrade};

const EPOCH: &str = "external-accounts";
const OLD_ACCOUNT: Uuid = Uuid::from_u128(1);
const REMAINING_ACCOUNT: Uuid = Uuid::from_u128(2);
const MAILBOX: Uuid = Uuid::from_u128(3);
const OTHER_ACCOUNT: Uuid = Uuid::from_u128(4);
const STEP_TIMEOUT: Duration = Duration::from_secs(90);
const MESSAGE_INTERVAL: u64 = 257;

/// Выбирает преобладающий тип изменений для отдельного нагрузочного прогона.
#[derive(Clone, Copy, Debug)]
enum Traffic {
    Accounts, // Zulip-подключения с редкими сообщениями и служебными изменениями.
    Messages, // Обычные сообщения с двумя контрольными событиями в конце.
}

impl Traffic {
    /// Возвращает расстояние между сообщениями в журнале этого прогона.
    fn message_interval(self) -> u64 {
        match self {
            Self::Accounts => MESSAGE_INTERVAL,
            Self::Messages => 1,
        }
    }

    /// Даёт длинному дисковому измерению время на штатные транзакции.
    fn step_timeout(self, count: u64, disk: bool) -> Duration {
        match (self, count, disk) {
            (Self::Messages, 100_000.., true) => Duration::from_secs(900),
            (Self::Messages, _, _) => Duration::from_secs(240),
            (Self::Accounts, _, _) => STEP_TIMEOUT,
        }
    }
}

/// Управляет восстановлением и считает запросы без накопления кадров в памяти.
pub(super) struct Api {
    count: u64,                  // Последняя позиция журнала первого владельца.
    traffic: Traffic,            // Тип событий на большей части журнала.
    closed: AtomicBool,          // Первый сокет уже отправил событие перед разрывом.
    sockets: AtomicUsize,        // Число подключений WebSocket первого владельца.
    pages: AtomicUsize,          // Число ручных чтений списка подключений обоих владельцев.
    final_snapshot: AtomicBool,  // Старое подключение удалено во Workspace.
    probe: Notify,               // Разрешение отправить изменение второму владельцу.
    pause: Notify,               // Сервер начал отправлять поток первому владельцу.
    resume: Notify,              // Второй владелец обработан, поток можно продолжить.
    sent: Notify,                // Сервер отправил последнее событие.
    ready: Notify,               // Клиент запросил счётчик после первого WSS ready.
    recovered: Notify,           // Клиент запросил счётчик после второго WSS ready.
    ready_requests: AtomicUsize, // Число запросов счётчика первого владельца.
}

impl Api {
    /// Создаёт два независимых журнала без предварительной подготовки событий.
    fn new(count: u64, traffic: Traffic) -> Self {
        Self {
            count,
            traffic,
            closed: AtomicBool::new(false),
            sockets: AtomicUsize::new(0),
            pages: AtomicUsize::new(0),
            final_snapshot: AtomicBool::new(false),
            probe: Notify::new(),
            pause: Notify::new(),
            resume: Notify::new(),
            sent: Notify::new(),
            ready: Notify::new(),
            recovered: Notify::new(),
            ready_requests: AtomicUsize::new(0),
        }
    }

    /// Возвращает последнюю позицию, которую получит первый сокет.
    fn before_close(&self) -> u64 {
        self.count / 2 + 1
    }

    /// Ограничивает серверную догонку до первого подключения WebSocket.
    fn rest_end(&self) -> u64 {
        (self.count / 10).min(1000)
    }

    /// Обслуживает реальные запросы выборки и кадры журнала.
    pub(super) async fn reply(
        &self,
        mut socket: HttpsSocket,
        request: Url,
        method: &str,
        headers: &str,
    ) {
        assert_eq!(method, "GET");
        let query: std::collections::HashMap<_, _> = request.query_pairs().collect();
        let path = request.path();
        if path.ends_with("/events/ws") {
            assert_eq!(query["epoch_generation"], EPOCH);
            let cursor = query["last_epoch_version"].parse().unwrap();
            socket.get_ref().get_ref().0.set_nodelay(true).unwrap();
            let socket = upgrade(socket, headers).await;
            if headers.contains("bearer.second") {
                assert_eq!(cursor, 0);
                self.other_socket(socket).await;
            } else {
                assert!(headers.contains("bearer.first"));
                self.burst_socket(socket, cursor).await;
            }
            return;
        }

        let user = if headers.contains("authorization: Bearer second") {
            "second"
        } else {
            assert!(headers.contains("authorization: Bearer first"));
            "first"
        };
        let mut pagination = "";
        let body = if path.ends_with("/epoch/") {
            json!({"epoch_version":0,"epoch_generation":EPOCH})
        } else if path.ends_with("/events/") {
            let from = query["epoch_version>"].parse::<u64>().unwrap();
            let limit = query["page_limit"].parse::<u64>().unwrap();
            assert_eq!(query["epoch_generation"], EPOCH);
            assert_eq!(limit, 100);
            let to = if user == "second" {
                0
            } else if self.closed.load(Relaxed) {
                assert!((self.before_close()..=self.before_close() + 1).contains(&from));
                self.before_close() + 1
            } else {
                self.rest_end()
            };
            json!(
                ((from + 1)..=(from + limit).min(to))
                    .map(|v| burst_event(v, self.count, self.traffic))
                    .collect::<Vec<_>>()
            )
        } else if path.ends_with("/messenger/external_accounts/") {
            self.pages.fetch_add(1, Relaxed);
            assert_eq!(query["provider"], "zulip");
            assert_eq!(query["sort_key"], "uuid");
            assert_eq!(query["sort_dir"], "asc");
            assert_eq!(query["page_limit"], "50");
            assert!(!query.contains_key("page_marker"));
            pagination = "X-Pagination-Limit: 50\r\n";
            let (id, status) = if user == "second" {
                (OTHER_ACCOUNT, "active")
            } else if self.final_snapshot.load(Relaxed) {
                (REMAINING_ACCOUNT, "active")
            } else {
                (OLD_ACCOUNT, "new")
            };
            json!([{
                "uuid":id, "provider":"zulip","project_id":"project",
                "status":status,"disabled":false,
                "settings":{"server_url":"https://zulip.example/team"}
            }])
        } else if path.ends_with("/folders/") {
            json!([all_chats()])
        } else if path.ends_with(&format!("/folders/{}", Uuid::nil())) {
            if user == "first" {
                match self.ready_requests.fetch_add(1, Relaxed) {
                    0 => self.ready.notify_one(),
                    1 => self.recovered.notify_one(),
                    _ => {}
                }
            }
            all_chats()
        } else if path.ends_with("/streams/") || path.ends_with("/stream_topics/") {
            json!([])
        } else {
            panic!("неожиданный маршрут нагрузочного сервера: {path}");
        };
        let body = body.to_string();
        socket
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{pagination}\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        socket.get_mut().shutdown().await.unwrap();
    }

    /// Передаёт событие второму владельцу в момент, когда первый читает свой поток.
    async fn other_socket(&self, mut socket: WebSocketStream<HttpsSocket>) {
        send(&mut socket, ready(0)).await;
        self.probe.notified().await;
        send(
            &mut socket,
            account_event(1, "second", OTHER_ACCOUNT, "zulip", "updated"),
        )
        .await;
        keep_open(socket).await;
    }

    /// Выдаёт повтор последнего REST-события, догонку до ready и продолжение после разрыва.
    async fn burst_socket(&self, mut socket: WebSocketStream<HttpsSocket>, cursor: u64) {
        let connection = self.sockets.fetch_add(1, Relaxed);
        let before_close = self.before_close();
        if connection == 0 {
            assert_eq!(cursor, self.rest_end());
            for version in cursor..before_close {
                send(&mut socket, burst_event(version, self.count, self.traffic)).await;
                if version == self.rest_end() + 128 {
                    self.pause.notify_one();
                    if matches!(self.traffic, Traffic::Accounts) {
                        self.resume.notified().await;
                    }
                }
            }
            send(&mut socket, ready(before_close - 1)).await;
            self.closed.store(true, Relaxed);
            send(
                &mut socket,
                burst_event(before_close, self.count, self.traffic),
            )
            .await;
            socket.close(None).await.unwrap();
        } else {
            assert_eq!(connection, 1);
            assert_eq!(cursor, before_close + 1);
            for version in cursor..=self.count {
                if version == self.count - 1 {
                    self.final_snapshot.store(true, Relaxed);
                }
                send(&mut socket, burst_event(version, self.count, self.traffic)).await;
            }
            self.sent.notify_one();
            send(&mut socket, ready(self.count)).await;
            keep_open(socket).await;
        }
    }
}

/// Записывает кадр и ждёт места в сокете перед построением следующего.
async fn send(socket: &mut WebSocketStream<HttpsSocket>, json: Value) {
    socket.send(Frame::text(json.to_string())).await.unwrap();
}

/// Отвечает на проверку связи, пока клиент занят записью другого журнала.
async fn keep_open(mut socket: WebSocketStream<HttpsSocket>) {
    while matches!(
        socket.next().await,
        Some(Ok(Frame::Ping(_) | Frame::Pong(_)))
    ) {
        if socket.flush().await.is_err() {
            break;
        }
    }
}

/// Объявляет, до какой позиции сокет догнал журнал.
fn ready(cursor: u64) -> Value {
    json!({"type":"ready", "epoch_generation":EPOCH, "epoch_version":cursor})
}

/// Возвращает счётчик для готового журнала и первую системную строку каталога.
fn all_chats() -> Value {
    json!({
        "uuid":Uuid::nil(),"title":"Все чаты","system_type":"all","project_id":"project",
        "folder_items":[],"unread_count":0,"created_at":"2026-01-01T00:00:00Z",
        "updated_at":"2026-01-01T00:00:00Z"
    })
}

/// Генерирует событие по позиции. Почтовое изменение приходит один раз в конце.
fn burst_event(version: u64, count: u64, traffic: Traffic) -> Value {
    if version == count {
        return account_event(version, "first", MAILBOX, "imap_smtp", "updated");
    }
    if version == count - 1 {
        return account_event(version, "first", OLD_ACCOUNT, "zulip", "deleted");
    }
    if version.is_multiple_of(traffic.message_interval()) {
        let mut event = messenger_flood_event(version);
        event["epoch_generation"] = json!(EPOCH);
        if matches!(traffic, Traffic::Messages) {
            event["payload"]["source_name"] = json!("native");
            event["payload"]["read"] = json!(false);
        }
        return event;
    }
    if version.is_multiple_of(100) {
        return account_event(version, "first", OLD_ACCOUNT, "caldav", "updated");
    }
    let id = Uuid::from_u128(u128::from(version) + 10);
    account_event(version, "first", id, "zulip", "created")
}

/// Собирает публичный конверт REST и WSS со снимком без настроек.
fn account_event(version: u64, user: &str, id: Uuid, provider: &str, action: &str) -> Value {
    json!({
        "schema_version":1,"uuid":Uuid::from_u128(1_000_000 + u128::from(version)),
        "epoch_generation":EPOCH,"epoch_version":version,"project_id":"project","user_uuid":user,
        "object_type":"external_account","action":action,
        "payload":{
            "kind":format!("external_account.{action}"),"uuid":id,
            "snapshot":{"uuid":id,"provider":provider,"project_id":"project",
                "status":"active","disabled":false}
        }
    })
}

/// Ждёт нужную позицию после фиксации в SQLite через публичный Sync.
async fn wait_cursor(sync: &Sync, owner: &OwnerContext, version: u64, deadline: Duration) {
    timeout(deadline, async {
        while !sync
            .cursor(owner, SOURCE_ID)
            .unwrap()
            .is_some_and(|cursor| cursor.epoch_version >= version)
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("не дошли до позиции {version} для {}", owner.user_id));
}

/// Ждёт наблюдаемый шаг тестового сервера.
async fn wait_step(step: &Notify, description: &str, deadline: Duration) {
    timeout(deadline, step.notified()).await.expect(description);
}

/// Проверяет штатный Runtime, изоляцию двух владельцев и один почтовый сигнал на весь поток.
async fn flood(count: u64, profile: Option<&Path>, traffic: Traffic) {
    let deadline = traffic.step_timeout(count, profile.is_some());
    let api = Arc::new(Api::new(count, traffic));
    let (server, network) = serve(Arc::new(HistoryApi {
        external_accounts: Some(api.clone()),
        ..HistoryApi::default()
    }))
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let first = fixture.login_at(&server, "first");
    let second = fixture.login_at(&server, "second");
    let generation = |owner: &OwnerContext| {
        fixture
            .auth
            .snapshot()
            .iter()
            .find(|s| s.context == *owner)
            .unwrap()
            .generation
    };
    let first_generation = generation(&first);
    let second_generation = generation(&second);
    let storage = Arc::new(
        profile
            .map_or_else(Storage::in_memory, Storage::open)
            .unwrap(),
    );
    let sync = Arc::new(Sync::new(fixture.auth.clone(), storage.clone()));
    let source = Arc::new(
        MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref())
            .unwrap(),
    );
    let runtime = Runtime::new(sync.clone(), vec![source.clone()]).unwrap();
    let initial = source
        .external_accounts_page(&fixture.auth, &first, first_generation, None)
        .await
        .unwrap();
    assert_eq!(initial.accounts[0].id, OLD_ACCOUNT);
    assert_eq!(initial.accounts[0].status, ExternalAccountStatus::New);
    let mut first_changes = sync
        .subscribe_external_accounts(&first, first_generation)
        .unwrap();
    let mut second_changes = sync
        .subscribe_external_accounts(&second, second_generation)
        .unwrap();
    let changes = sync.subscribe();
    let (stop_audit, stopped_audit) = oneshot::channel();
    let audit = tokio::spawn(audit_shared_changes(
        changes,
        first.clone(),
        first_generation,
        stopped_audit,
    ));
    let (stop, stopped) = oneshot::channel();
    let started = Instant::now();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));

    wait_step(&api.pause, "первый сокет не начал догонку", deadline).await;
    timeout(STEP_TIMEOUT, second_changes.changed())
        .await
        .expect("второй аккаунт не получил сигнал готовности")
        .unwrap();
    let probe_started = Instant::now();
    api.probe.notify_one();
    timeout(STEP_TIMEOUT, async {
        loop {
            second_changes.changed().await.unwrap();
            if sync
                .cursor(&second, SOURCE_ID)
                .unwrap()
                .unwrap()
                .epoch_version
                == 1
            {
                break;
            }
        }
    })
    .await
    .expect("второй аккаунт не получил scoped-сигнал после фиксации");
    let second_account_time = probe_started.elapsed();
    assert!(
        sync.cursor(&first, SOURCE_ID)
            .unwrap()
            .unwrap()
            .epoch_version
            < count
    );
    api.resume.notify_one();
    wait_step(&api.ready, "первый клиент не обработал WSS ready", deadline).await;
    let first_ready = started.elapsed();
    wait_step(
        &api.sent,
        "второй сокет не закончил выдачу событий",
        deadline,
    )
    .await;
    let drained = Instant::now();
    wait_cursor(&sync, &first, count, deadline).await;
    let drain_time = drained.elapsed();
    wait_step(
        &api.recovered,
        "клиент не обработал WSS ready после разрыва",
        deadline,
    )
    .await;
    assert_eq!(
        sync.cursor(&first, SOURCE_ID)
            .unwrap()
            .unwrap()
            .epoch_version,
        count
    );
    assert_eq!(
        sync.cursor(&second, SOURCE_ID)
            .unwrap()
            .unwrap()
            .epoch_version,
        1
    );
    assert_eq!(api.sockets.load(Relaxed), 2);

    // Подписчик A ни разу не читал изменения, B не получил запрос сверки за A.
    assert!(first_changes.has_changed().unwrap());
    assert!(!second_changes.has_changed().unwrap());
    assert_eq!(
        api.pages.load(Relaxed),
        1,
        "Runtime сам запросил ещё одну страницу подключений"
    );

    let first_page = source
        .external_accounts_page(&fixture.auth, &first, first_generation, None)
        .await
        .unwrap();
    let second_page = source
        .external_accounts_page(&fixture.auth, &second, second_generation, None)
        .await
        .unwrap();
    assert!(first_page.next_page_marker.is_none());
    assert_eq!(first_page.accounts.len(), 1);
    assert_eq!(first_page.accounts[0].id, REMAINING_ACCOUNT);
    assert_eq!(first_page.accounts[0].status, ExternalAccountStatus::Active);
    assert_eq!(second_page.accounts.len(), 1);
    assert_eq!(second_page.accounts[0].id, OTHER_ACCOUNT);
    assert_eq!(api.pages.load(Relaxed), 3);
    let message_interval = traffic.message_interval();
    let last_message_version = (count - 2) / message_interval * message_interval;
    let last_message_id = Uuid::from_u128(10_000 + u128::from(last_message_version)).to_string();
    assert!(storage.message(&first, &last_message_id).unwrap().is_some());
    assert!(
        storage
            .message(&second, &last_message_id)
            .unwrap()
            .is_none()
    );
    stop_audit.send(()).unwrap();
    let (mailbox_count, message_count) = timeout(STEP_TIMEOUT, audit).await.unwrap().unwrap();
    assert_eq!(mailbox_count, 1);
    assert_eq!(message_count, last_message_version / message_interval);

    println!(
        "traffic={traffic:?} events={count} messages={message_count} rest={} wss={} ready_ms={} drain_ms={} total_ms={} second_account_ms={} requests={}",
        api.rest_end() + 1,
        count - api.rest_end() + 1,
        first_ready.as_millis(),
        drain_time.as_millis(),
        started.elapsed().as_millis(),
        second_account_time.as_millis(),
        api.pages.load(Relaxed)
    );
    fixture.auth.logout(&first.account_id).unwrap();
    timeout(STEP_TIMEOUT, async {
        while first_changes.changed().await.is_ok() {}
    })
    .await
    .expect("подписка старого поколения осталась открыта после выхода");
    assert!(
        sync.subscribe_external_accounts(&first, first_generation)
            .is_err()
    );
    assert!(!second_changes.has_changed().unwrap());
    stop.send(()).unwrap();
    timeout(STEP_TIMEOUT, worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    network.abort();
    if let Some(path) = profile {
        drop(sync);
        drop(storage);
        let reopened = Storage::open(path).unwrap();
        assert_eq!(
            reopened
                .cursor(&first, SOURCE_ID)
                .unwrap()
                .unwrap()
                .epoch_version,
            count
        );
        assert!(
            reopened
                .message(&first, &last_message_id)
                .unwrap()
                .is_some()
        );
        let connection = rusqlite::Connection::open(path).unwrap();
        let persisted_count = connection
            .query_row(
                "SELECT COUNT(*) FROM sync_messages WHERE account_id = ?1",
                [&first.account_id.0],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(u64::try_from(persisted_count).unwrap(), message_count);
        let mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        println!(
            "sqlite_bytes={} journal_mode={mode}",
            path.metadata().unwrap().len()
        );
    }
}

/// Обслуживает общий канал так же, как обычно работающий подписчик почты и сообщений.
async fn audit_shared_changes(
    mut changes: tokio::sync::broadcast::Receiver<SyncUpdate>,
    owner: OwnerContext,
    generation: SessionGeneration,
    mut stop: oneshot::Receiver<()>,
) -> (u64, u64) {
    let mut mailboxes = 0;
    let mut messages = 0;
    loop {
        tokio::select! {
            biased;
            update = changes.recv() => {
                let update = update.expect("непрерывный читатель потерял общие сигналы");
                match update.change {
                    SyncChange::MailChanged(change) => {
                        assert_eq!(update.context, owner);
                        assert_eq!(update.generation, generation);
                        assert_eq!(change.resource, MailResource::Mailbox);
                        assert_eq!(change.kind, MailChangeKind::Updated);
                        assert_eq!(change.id, MAILBOX);
                        mailboxes += 1;
                    }
                    SyncChange::HistoryMessageCreated { .. } => {
                        assert_eq!(update.context, owner);
                        messages += 1;
                    }
                    _ => {}
                }
            }
            _ = &mut stop => return (mailboxes, messages),
        }
    }
}

/// Проверяет 10 тысяч изменений в штатном запуске автотестов.
#[tokio::test]
async fn external_accounts_flood_ten_thousand() {
    flood(10_000, None, Traffic::Accounts).await;
}

/// Измеряет задержку штатных дисковых транзакций и проверяет позицию после открытия базы.
#[tokio::test]
#[ignore = "явный измерительный прогон с дисковым профилем"]
async fn external_accounts_flood_disk() {
    flood_disk(1_000, Traffic::Accounts).await;
}

/// Повторяет штатный нагрузочный сценарий с дисковым профилем.
#[tokio::test]
#[ignore = "длительный измерительный прогон с дисковым профилем"]
async fn external_accounts_flood_disk_ten_thousand() {
    flood_disk(10_000, Traffic::Accounts).await;
}

/// Измеряет плотный поток обычных сообщений в постоянной SQLite.
#[tokio::test]
#[ignore = "явный дисковый прогон сообщений"]
async fn native_message_flood_disk_ten_thousand() {
    flood_disk(10_000, Traffic::Messages).await;
}

/// Проверяет длительный плотный поток с теми же транзакциями SQLite в памяти.
#[tokio::test]
#[ignore = "явный нагрузочный прогон сообщений"]
async fn native_message_flood_one_hundred_thousand() {
    flood(100_000, None, Traffic::Messages).await;
}

/// Повторяет большой поток на диске для отдельной приёмки производительности.
#[tokio::test]
#[ignore = "длительный дисковый прогон сообщений"]
async fn native_message_flood_disk_one_hundred_thousand() {
    flood_disk(100_000, Traffic::Messages).await;
}

/// Создаёт временную базу и удаляет её после измерения дисковых транзакций.
async fn flood_disk(count: u64, traffic: Traffic) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("external-accounts.sqlite");
    flood(count, Some(&path), traffic).await;
}

/// Запрещает запись позиции и проверяет, что сверка происходит только после фиксации.
#[test]
fn external_accounts_publish_only_after_cursor_commit() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("first");
    let generation = fixture.auth.snapshot()[0].generation;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("external-accounts.sqlite");
    let storage = Arc::new(Storage::open(&path).unwrap());
    let database = rusqlite::Connection::open(path).unwrap();
    let sync = Sync::new(fixture.auth.clone(), storage);
    let mut changes = sync
        .subscribe_external_accounts(&owner, generation)
        .unwrap();
    let cursor = Cursor {
        epoch_generation: EPOCH.into(),
        epoch_version: 1,
    };
    let event = Event::ExternalAccountsChanged(cursor.clone());
    database.execute_batch(
        "CREATE TRIGGER reject_cursor BEFORE INSERT ON sync_cursors BEGIN SELECT RAISE(FAIL, 'test'); END;"
    ).unwrap();
    assert!(
        sync.apply(&owner, generation, SOURCE_ID, event.clone())
            .is_err()
    );
    assert_eq!(sync.cursor(&owner, SOURCE_ID).unwrap(), None);
    assert!(!changes.has_changed().unwrap());
    database
        .execute_batch("DROP TRIGGER reject_cursor")
        .unwrap();
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, event.clone())
            .unwrap(),
        ApplyOutcome::Applied
    );
    assert_eq!(sync.cursor(&owner, SOURCE_ID).unwrap(), Some(cursor));
    assert!(changes.has_changed().unwrap());
    let _ = changes.borrow_and_update();
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, event).unwrap(),
        ApplyOutcome::Duplicate
    );
    assert!(!changes.has_changed().unwrap());
}

/// Измеряет обработку 100 тысяч изменений и цену генерации тестового потока.
#[tokio::test]
#[ignore = "явный нагрузочный прогон"]
async fn external_accounts_flood_one_hundred_thousand() {
    const EVENTS: u64 = 100_000;
    let server_start = Instant::now();
    let wire_bytes: usize = (1..=EVENTS)
        .map(|version| black_box(burst_event(version, EVENTS, Traffic::Accounts).to_string()).len())
        .sum();
    println!(
        "server_encode_ms={} wire_bytes={wire_bytes}",
        server_start.elapsed().as_millis()
    );
    flood(EVENTS, None, Traffic::Accounts).await;
}
