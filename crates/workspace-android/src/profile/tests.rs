//! Проверяет команды Android-профиля с двумя входами и общими клиентами на локальном HTTPS.

mod media_cache;

use super::*;
use crate::{
    chat_catalog::ChatCatalogStatus, chat_conversation::ChatMessageDelivery,
    mail_compose::MailReplyMode, secret_store::SecretStoreError, sections::SectionReadError,
};
use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use workspace_core::{
    auth::{IamClient, IamError, IamProject, IamToken},
    messenger::SOURCE_ID,
    storage::Cursor,
    sync::Event,
};

mod protection;

const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
const PROJECT: &str = "00000000-0000-0000-0000-000000000001";
const A: &str = "00000000-0000-0000-0000-000000000002";
const B: &str = "00000000-0000-0000-0000-000000000003";
const CHAT: &str = "00000000-0000-0000-0000-000000000004";
const FOLDER: &str = "00000000-0000-0000-0000-000000000005";
const MESSAGE: &str = "00000000-0000-0000-0000-000000000006";
const CALENDAR: &str = "00000000-0000-0000-0000-000000000007";
const EVENT: &str = "00000000-0000-0000-0000-000000000008";
const TOPIC: &str = "00000000-0000-0000-0000-000000000009";
const CHAT_MESSAGE: &str = "00000000-0000-0000-0000-000000000010";
const MAILBOX: &str = "00000000-0000-0000-0000-000000000011";
const DRAFTS: &str = "00000000-0000-0000-0000-000000000012";
const HTML_DRAFT: &str = "00000000-0000-0000-0000-000000000013";
const LOCAL_DRAFT: &str = "00000000-0000-0000-0000-000000000014";
const FOREIGN_CHAT_MESSAGE: &str = "00000000-0000-0000-0000-000000000015";
const REACTION: &str = "00000000-0000-0000-0000-000000000016";
const ALT_CHAT: &str = "00000000-0000-0000-0000-000000000017";
const ALT_TOPIC: &str = "00000000-0000-0000-0000-000000000018";
const AVATAR_A: &str = "00000000-0000-0000-0000-000000000019";
const AVATAR_B: &str = "00000000-0000-0000-0000-000000000020";
const AVATAR_A_NEW: &str = "00000000-0000-0000-0000-000000000026";
const PEER_CHAT: &str = "00000000-0000-0000-0000-000000000027";
const MEDIA_MESSAGE: &str = "00000000-0000-0000-0000-000000000024";
const MEDIA_FILE: &str = "00000000-0000-0000-0000-000000000025";
const UPLOADED_CHAT_FILE: &str = "00000000-0000-0000-0000-000000000021";
const MEDIA_DRAFT: &str = "00000000-0000-0000-0000-000000000022";
const UPLOADED_MAIL_FILE: &str = "00000000-0000-0000-0000-000000000023";
const FILE_HASH: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const FROM: &str = "2026-10-14T00:00:00Z";
const TO: &str = "2026-10-15T00:00:00Z";

mod attachment_preview;
mod chat_stickers_polls;
mod mailbox_connection;
mod push_lifecycle;
mod rich_mail;
mod workspace_calls;

/// Подменяет системное хранилище для проверки Android-адаптера без Keystore на Windows.
#[derive(Default)]
struct TestSecrets(Mutex<HashMap<String, String>>); // Записи одного тестового профиля.

impl AndroidSecretStore for TestSecrets {
    /// Читает запись из тестового профиля.
    fn load(&self, key: String) -> Result<Option<String>, SecretStoreError> {
        Ok(self.0.lock().unwrap().get(&key).cloned())
    }

    /// Сохраняет запись по ключу, выданному Auth.
    fn save(&self, key: String, value: String) -> Result<(), SecretStoreError> {
        self.0.lock().unwrap().insert(key, value);
        Ok(())
    }

    /// Удаляет запись одного аккаунта.
    fn remove(&self, key: String) -> Result<(), SecretStoreError> {
        self.0.lock().unwrap().remove(&key);
        Ok(())
    }
}

/// Загружает только запрошенную строку и не переиспользует фото после отзыва или между входами.
#[tokio::test]
async fn catalog_avatar_checks_owner_row_revision_and_subscription() {
    let (origin, server, requests) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let bob = sign_in(&profile, &origin, "bob", None).await;
    let a = profile
        .subscribe_to_chat_catalog(alice.owner.clone(), alice.generation)
        .unwrap();
    let b = profile
        .subscribe_to_chat_catalog(bob.owner.clone(), bob.generation)
        .unwrap();
    for (catalog, expected) in [(&a, AVATAR_A), (&b, AVATAR_B)] {
        timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = catalog.next().await.unwrap();
                if snapshot.status == ChatCatalogStatus::Ready {
                    let rows = snapshot.rows.unwrap();
                    assert_eq!(
                        rows.iter()
                            .find(|row| row.id == CHAT)
                            .unwrap()
                            .avatar_revision
                            .as_deref(),
                        Some(expected)
                    );
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(b.load_avatar(CHAT.into(), AVATAR_A.into()).await, None);
    assert_eq!(a.load_avatar(ALT_CHAT.into(), AVATAR_A.into()).await, None);
    assert!(requests.lock().unwrap().is_empty());
    let (first, shared) = tokio::join!(
        a.load_avatar(CHAT.into(), AVATAR_A.into()),
        a.load_avatar(CHAT.into(), AVATAR_A.into()),
    );
    assert_eq!(first.as_deref(), Some(&b"GIF89aAlice"[..]));
    assert_eq!(first, shared);
    assert_eq!(
        b.load_avatar(CHAT.into(), AVATAR_B.into()).await.as_deref(),
        Some(&b"GIF89aBob"[..])
    );
    assert_eq!(
        requests.lock().unwrap().as_slice(),
        [("avatar".into(), A.into()), ("avatar".into(), B.into())]
    );

    let services = profile.services().unwrap();
    services
        .sync
        .apply(
            &alice.owner.clone().into(),
            SessionGeneration(alice.generation),
            SOURCE_ID,
            Event::FileDeleted {
                cursor: Cursor {
                    epoch_generation: "fixture".into(),
                    epoch_version: 1,
                },
                file_id: AVATAR_A.parse().unwrap(),
            },
        )
        .unwrap();
    assert_eq!(a.load_avatar(CHAT.into(), AVATAR_A.into()).await, None);
    assert!(b.load_avatar(CHAT.into(), AVATAR_B.into()).await.is_some());

    b.stop();
    assert_eq!(b.load_avatar(CHAT.into(), AVATAR_B.into()).await, None);
    let previous_b = profile
        .subscribe_to_chat_catalog(bob.owner.clone(), bob.generation)
        .unwrap();
    profile.logout(bob.owner, bob.generation).await.unwrap();
    assert_eq!(
        previous_b.load_avatar(CHAT.into(), AVATAR_B.into()).await,
        None
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    drop(services);
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Выдаёт изолированные токены двух вымышленных аккаунтов.
struct TestIam;

impl IamClient for TestIam {
    /// Переиспользует нормализацию IAM, не вызывая реальный сервер.
    fn normalize_server(&self, server: &str) -> Result<String, IamError> {
        WorkspaceIamHttp::new().normalize_server(server)
    }

    /// Требует OTP для A и возвращает токен выбранного пользователя.
    fn login(
        &self,
        _: &str,
        login: &str,
        _: &str,
        otp: Option<&str>,
    ) -> Result<IamToken, IamError> {
        match login {
            "alice" if otp == Some("123456") => Ok(token(A, None)),
            "alice" => Err(IamError::OtpRequired),
            "bob" => Ok(token(B, None)),
            _ => Err(IamError::InvalidCredentials),
        }
    }

    /// Возвращает один доступный проект для обоих тестовых аккаунтов.
    fn projects(&self, _: &str, _: &str) -> Result<Vec<IamProject>, IamError> {
        Ok(vec![IamProject {
            id: PROJECT.into(),
            name: "Fixture".into(),
            organization_id: None,
        }])
    }

    /// Подтверждает проект без изменения владельца токена.
    fn select_project(&self, _: &str, refresh: &str, project: &str) -> Result<IamToken, IamError> {
        Ok(token(refresh, Some(project)))
    }

    /// Продлевает вход того же аккаунта после повторного открытия профиля.
    fn refresh(&self, _: &str, refresh: &str) -> Result<IamToken, IamError> {
        Ok(token(refresh, Some(PROJECT)))
    }
}

/// Собирает локальный токен, по которому HTTPS-фикстура различает два аккаунта.
fn token(user: &str, project: Option<&str>) -> IamToken {
    IamToken {
        access_token: user.into(),
        refresh_token: Some(user.into()),
        expires_in: Duration::from_secs(3_600),
        user_id: user.into(),
        project_id: project.map(str::to_owned),
        organization_id: None,
    }
}

/// Открывает тот же профиль, что Android, с локальным IAM и явной CA только в тесте.
fn open_fixture(directory: &Path, secrets: Arc<TestSecrets>) -> Arc<WorkspaceProfile> {
    open_fixture_with_protection(directory, secrets, ProfileProtection::NotConfigured)
}

/// Подключает локальные сервисы и выбранное хранилище ключей без системного TLS другого хоста.
fn open_fixture_with_protection(
    directory: &Path,
    secrets: Arc<TestSecrets>,
    protection: ProfileProtection,
) -> Arc<WorkspaceProfile> {
    let accounts = Arc::new(JsonAccountStore::open(directory).unwrap());
    let auth = Auth::new(
        Arc::new(TestIam),
        accounts,
        Arc::new(AndroidSecrets(secrets)),
    );
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    let source = MessengerSource::with_private_ca(ca.as_ref()).unwrap();
    let source = match protection.ready() {
        Some(encryption) => {
            source.with_chat_encryption(encryption.engine.clone(), encryption.device)
        }
        None => source,
    };
    WorkspaceProfile::new_with_encryption(
        directory,
        auth.clone(),
        Arc::new(Storage::open(directory.join("messenger.sqlite3")).unwrap()),
        Arc::new(source),
        MailClient::with_private_ca(auth.clone(), ca.as_ref()).unwrap(),
        CalendarClient::with_private_ca(auth, ca.as_ref()).unwrap(),
        protection,
    )
    .unwrap()
}

/// Методы записи и локальные тестовые пользователи, принятые HTTPS-фикстурой.
type FixtureWrites = Arc<Mutex<Vec<(String, String)>>>;

/// Останавливает один точный запрос после приёма сервером и до отправки ответа.
struct FixtureDelay {
    path: String,                   // Путь, который нужно задержать.
    arrived: oneshot::Sender<()>,   // Запрос полностью принят.
    release: oneshot::Receiver<()>, // Продолжение разрешено сценарием теста.
}

/// Держит необязательную задержку следующего подходящего запроса.
type FixtureDelays = Arc<Mutex<Option<FixtureDelay>>>;

/// Управляет состоянием двух записей локального сервера между подтверждениями.
#[derive(Default)]
struct FixtureReviewState {
    chat_extras: Option<chat_stickers_polls::Fixture>, // Каталог и опросы локального сценария.
    unread_anchor: bool, // Первый ответ непрочитанного для отдельной фикстуры.
    preview: Option<attachment_preview::Fixture>, // Формат вложения и создание папки.
    push: Option<push_lifecycle::Fixture>, // Локальный договор доставки по отдельному сценарию.
    calls: Option<workspace_calls::Fixture>, // Локальный договор Calls по отдельному сценарию.
    rich: rich_mail::Fixture, // Редакция HTML и тип оригинала.
    mailbox: Option<mailbox_connection::Fixture>, // Подтверждение новых почтовых подключений.

    topic_done: AtomicBool, // Фактический признак завершённости тестовой темы.
    avatar_removed: AtomicBool, // Профиль больше не возвращает старую ссылку.
    avatar_unavailable: AtomicBool, // Справочник временно отвечает 503.
    avatar_updated: AtomicBool, // Сервер принял загрузку нового аватара.
    protected: bool,        // Локальный сервер показывает подтверждённый защищённый режим чата.
    key_rotated: AtomicBool, // Для новых сообщений теперь нужен другой ключ.
    protected_ciphertext: Mutex<Option<String>>, // Готовый конверт из очереди Core для подтверждённой строки.
}

/// Подготавливает сигналы для одного будущего запроса.
fn delay_fixture_request(
    delays: &FixtureDelays,
    path: String,
) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (arrived, waiting) = oneshot::channel();
    let (resume, release) = oneshot::channel();
    *delays.lock().unwrap() = Some(FixtureDelay {
        path,
        arrived,
        release,
    });
    (waiting, resume)
}

/// Запускает локальное HTTPS и отдаёт разные записи по подтверждённому токену.
async fn serve_sections() -> (String, tokio::task::JoinHandle<()>, FixtureWrites) {
    serve_sections_with_delays(FixtureDelays::default()).await
}

/// Поднимает тот же тестовый сервер с возможностью остановить один ответ.
async fn serve_sections_with_delays(
    delays: FixtureDelays,
) -> (String, tokio::task::JoinHandle<()>, FixtureWrites) {
    serve_sections_with_state(delays, Arc::default()).await
}

/// Запускает локальный сервер, чьи записи тест может менять между запросами.
async fn serve_sections_with_state(
    delays: FixtureDelays,
    review: Arc<FixtureReviewState>,
) -> (String, tokio::task::JoinHandle<()>, FixtureWrites) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let config = ServerConfig::builder_with_provider(ring::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(CERT).unwrap()],
            PrivateKeyDer::from_pem_slice(KEY).unwrap(),
        )
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(config));
    let writes = FixtureWrites::default();
    let capture = writes.clone();
    let media_draft = Arc::new(Mutex::new(None));
    let worker = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let tls = tls.clone();
            let capture = capture.clone();
            let delays = delays.clone();
            let media_draft = media_draft.clone();
            let review = review.clone();
            tokio::spawn(async move {
                let Ok(socket) = tls.accept(socket).await else {
                    return;
                };
                let mut stream = BufReader::new(socket);
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                let mut user = String::new();
                let mut length = 0;
                let mut multipart = false;
                let mut if_match = String::new();
                loop {
                    let mut header = String::new();
                    if stream.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.trim().split_once(':') {
                        if name.eq_ignore_ascii_case("authorization") {
                            user = value
                                .trim()
                                .strip_prefix("Bearer ")
                                .unwrap_or_default()
                                .into();
                        } else if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        } else if name.eq_ignore_ascii_case("content-type") {
                            multipart = value.trim().starts_with("multipart/form-data");
                        } else if name.eq_ignore_ascii_case("if-match") {
                            if_match = value.trim().to_owned();
                        }
                    }
                }
                let mut request = request.split_whitespace();
                let method = request.next().unwrap_or_default();
                let target = request.next().unwrap_or_default();
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let mut bytes = vec![0; length];
                stream.read_exact(&mut bytes).await.unwrap();
                let payload = if bytes.is_empty() {
                    Value::Null
                } else if multipart {
                    Value::String(String::from_utf8(bytes).unwrap())
                } else {
                    serde_json::from_slice(&bytes).unwrap()
                };
                let delay = {
                    let mut delays = delays.lock().unwrap();
                    if delays.as_ref().is_some_and(|delay| delay.path == path) {
                        delays.take()
                    } else {
                        None
                    }
                };
                if let Some(delay) = delay {
                    let _ = delay.arrived.send(());
                    let _ = delay.release.await;
                }
                if let Some(response) = review.calls.as_ref().and_then(|calls| {
                    calls.respond(method, path, query, &user, &if_match, &payload)
                }) {
                    let _ = stream.get_mut().write_all(response.as_bytes()).await;
                    return;
                }
                let file = |id| format!("/api/workspace/v1/messenger/files/{id}/actions/download");
                if method == "GET"
                    && [AVATAR_A, AVATAR_B, AVATAR_A_NEW]
                        .iter()
                        .any(|id| path == file(id))
                {
                    capture
                        .lock()
                        .unwrap()
                        .push(("avatar".into(), user.clone()));
                    let body: &[u8] = match (user.as_str(), path) {
                        (A, path) if path == file(&AVATAR_A) => b"GIF89aAlice",
                        (B, path) if path == file(&AVATAR_B) => b"GIF89aBob",
                        (A, path)
                            if path == file(&AVATAR_A_NEW)
                                && review.avatar_updated.load(Ordering::SeqCst) =>
                        {
                            b"GIF89aNewAlice"
                        }
                        _ => b"",
                    };
                    let status = if body.is_empty() {
                        "403 Forbidden"
                    } else {
                        "200 OK"
                    };
                    let headers = format!(
                        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: image/gif\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    stream
                        .get_mut()
                        .write_all(headers.as_bytes())
                        .await
                        .unwrap();
                    stream.get_mut().write_all(body).await.unwrap();
                    return;
                }
                if matches!(method, "POST" | "PUT" | "DELETE") {
                    capture.lock().unwrap().push((method.into(), user.clone()));
                }
                if method == "GET"
                    && let Some(bytes) = review
                        .chat_extras
                        .as_ref()
                        .and_then(|chat| chat.raster(path, &user))
                {
                    let headers = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: image/gif\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    );
                    let _ = stream.get_mut().write_all(headers.as_bytes()).await;
                    let _ = stream.get_mut().write_all(bytes).await;
                    return;
                }
                let inline = user == A && path == file(&rich_mail::RASTER);
                if inline {
                    capture
                        .lock()
                        .unwrap()
                        .push(("inline".into(), user.clone()));
                }
                let download = user == A
                    && [MEDIA_FILE, UPLOADED_MAIL_FILE]
                        .iter()
                        .any(|id| path == file(id));
                let (status, data) = if download || inline {
                    ("200 OK", Value::Null)
                } else {
                    fixture_response(method, path, query, &user, payload, &media_draft, &review)
                };
                let body = if inline {
                    review.rich.raster_bytes().to_owned()
                } else if download {
                    "hello".to_owned()
                } else if status.starts_with("204") {
                    String::new()
                } else {
                    data.to_string()
                };
                let content_type = if inline {
                    "application/octet-stream"
                } else if download && review.preview.is_some() && path == file(&MEDIA_FILE) {
                    "text/plain\r\nContent-Disposition: attachment; filename=fixture.txt"
                } else if download {
                    "application/octet-stream\r\nContent-Disposition: attachment; filename=fixture.bin"
                } else {
                    "application/json"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.get_mut().write_all(response.as_bytes()).await;
            });
        }
    });
    (origin, worker, writes)
}

/// Возвращает договорённые ответы разделов для каждого из двух токенов.
fn fixture_response(
    method: &str,
    path: &str,
    query: &str,
    user: &str,
    payload: Value,
    media_draft: &Mutex<Option<Value>>,
    review: &FixtureReviewState,
) -> (&'static str, Value) {
    if let Some(response) = review
        .push
        .as_ref()
        .and_then(|push| push.respond(method, path, user, &payload))
    {
        return response;
    }
    if let Some(response) = review
        .preview
        .as_ref()
        .and_then(|preview| preview.respond(method, path, user, &payload))
    {
        return response;
    }
    if let Some(response) = review
        .chat_extras
        .as_ref()
        .and_then(|chat| chat.respond(method, path, query, user, &payload))
    {
        return response;
    }
    if let Some(response) = review
        .mailbox
        .as_ref()
        .and_then(|mailbox| mailbox.respond(method, path, user, &payload))
    {
        return response;
    }
    let label = match user {
        A => "Alice",
        B => "Bob",
        _ => return ("401 Unauthorized", Value::Null),
    };
    let event = || json!({"uuid":EVENT,"calendar_uuid":CALENDAR,"project_id":PROJECT,"payload":{"kind":"event","title":label,"starts_at":"2026-10-14T12:00:00Z","ends_at":"2026-10-14T13:00:00Z"}});
    let message = || json!({"uuid":MESSAGE,"folder_uuid":FOLDER,"external_account_uuid":MAILBOX,"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","from_address":"sender@example.test","to_addresses":[],"cc_addresses":[],"bcc_addresses":[],"subject":label,"read":false,"starred":false,"draft":false,"delivery_status":"received","attachment_urns":(user == A).then(||format!("urn:file:{MEDIA_FILE}")).into_iter().collect::<Vec<_>>(),"payload":{"kind":"multipart","parts":[{"kind":"text","content":label}]}});
    let chat_message = |id, author, text: &str, time| json!({"uuid":id,"stream_uuid":CHAT,"topic_uuid":TOPIC,"project_id":PROJECT,"user_uuid":user,"author_uuid":author,"created_at":time,"payload":{"kind":"markdown","content":text}});
    let own_message = || chat_message(CHAT_MESSAGE, user, label, "2026-10-14T12:00:00Z");
    let foreign_message =
        || chat_message(FOREIGN_CHAT_MESSAGE, A, "Shared", "2026-10-14T12:00:01Z");
    let attachment_message = || {
        chat_message(
            MEDIA_MESSAGE,
            A,
            &format!("Файл\n\n[fixture.bin](urn:file:{MEDIA_FILE})"),
            "2026-10-14T12:00:02Z",
        )
    };
    let file = |id, name, stream: Option<&str>| json!({"uuid":id,"project_id":PROJECT,"user_uuid":user,"stream_uuid":stream,"name":name,"content_type":"application/octet-stream","size_bytes":5,"hash":FILE_HASH});
    let body = match path {
        path if path == format!("/api/workspace/v1/mail/drafts/{MEDIA_DRAFT}") && user == A => {
            let mut stored = media_draft.lock().unwrap();
            let row = stored.get_or_insert_with(|| json!({"uuid":MEDIA_DRAFT,"folder_uuid":DRAFTS,"external_account_uuid":MAILBOX,"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","updated_at":"2026-10-14T12:15:00Z","from_address":"member@example.test","to_addresses":["recipient@example.test"],"cc_addresses":[],"bcc_addresses":[],"subject":"Черновик","read":false,"starred":false,"draft":true,"delivery_status":"draft","attachment_urns":[],"payload":{"kind":"multipart","parts":[{"kind":"text","content":"Текст"}]}}));
            if method == "PUT" {
                row.as_object_mut()
                    .unwrap()
                    .extend(payload.as_object().unwrap().clone());
            }
            row.clone()
        }
        path if path == format!("/api/workspace/v1/mail/drafts/{HTML_DRAFT}")
            || path == format!("/api/workspace/v1/mail/drafts/{LOCAL_DRAFT}") =>
        {
            let local = path.ends_with(LOCAL_DRAFT);
            json!({"uuid":if local {LOCAL_DRAFT} else {HTML_DRAFT},"folder_uuid":DRAFTS,"external_account_uuid":(!local).then_some(MAILBOX),"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","updated_at":"2026-10-14T12:15:00Z","from_address":"sender@example.test","to_addresses":["recipient@example.test"],"cc_addresses":[],"bcc_addresses":[],"subject":"Format","read":false,"starred":false,"draft":true,"delivery_status":"draft","attachment_urns":["urn:file:fixture"],"payload":{"kind":"multipart","parts":[{"kind":"html","content":"<p>Visible body</p>"}]}})
        }
        "/api/workspace/v1/messenger/streams/" => {
            let avatar = format!("urn:image:{}", if user == A { AVATAR_A } else { AVATAR_B });
            json!([{"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":review.protected,"avatar":avatar},{"uuid":ALT_CHAT,"name":"Spare","project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":false}])
        }
        "/api/workspace/v1/messenger/stream_topics/" => {
            json!([{"uuid":TOPIC,"stream_uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"is_done":review.topic_done.load(Ordering::SeqCst)},{"uuid":ALT_TOPIC,"stream_uuid":ALT_CHAT,"name":"Spare topic","project_id":PROJECT,"user_uuid":user}])
        }
        path if path.ends_with(PEER_CHAT) && user == A => {
            json!({"uuid":PEER_CHAT,"name":"Bob","project_id":PROJECT,"user_uuid":A,"private":true,"direct_user_uuid":B,"is_archived":false,"encryption":false,"notification_mode":"all_messages"})
        }
        path if path.ends_with(CHAT) => {
            let key = if review.key_rotated.load(Ordering::SeqCst) {
                protection::ROTATED_CHAT_KEY
            } else {
                protection::CHAT_KEY
            };
            json!({"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"owner":A,"private":false,"is_archived":false,"encryption":review.protected,"current_encryption_key_uuid":key,"notification_mode":"all_messages"})
        }
        path if path.ends_with(TOPIC) => {
            json!({"uuid":TOPIC,"stream_uuid":CHAT,"project_id":PROJECT,"user_uuid":user,"is_done":review.topic_done.load(Ordering::SeqCst),"notification_mode":"default"})
        }
        path if path.ends_with(&format!("/{TOPIC}/actions/toggle_done/invoke"))
            && method == "POST" =>
        {
            review.topic_done.fetch_xor(true, Ordering::SeqCst);
            return ("503 Service Unavailable", Value::Null);
        }
        path if path.ends_with(ALT_CHAT) => {
            json!({"uuid":ALT_CHAT,"name":"Второй канал","project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":false,"notification_mode":"all_messages"})
        }
        path if path.ends_with(ALT_TOPIC) => {
            json!({"uuid":ALT_TOPIC,"stream_uuid":ALT_CHAT,"project_id":PROJECT,"user_uuid":user,"is_done":false,"notification_mode":"default"})
        }
        "/api/workspace/v1/messenger/messages/"
            if review.protected && method == "POST" && user == A =>
        {
            let topic_id: uuid::Uuid = TOPIC.parse().unwrap();
            let public_id =
                uuid::Uuid::new_v5(&topic_id, payload["uuid"].as_str().unwrap().as_bytes());
            return (
                "201 Created",
                json!({
                    "uuid":public_id, "stream_uuid":CHAT, "topic_uuid":TOPIC, "project_id":PROJECT,
                    "user_uuid":A, "author_uuid":A, "source_name":"native", "payload":payload["payload"],
                }),
            );
        }
        "/api/workspace/v1/messenger/messages/"
            if query.contains(&format!("stream_uuid={ALT_CHAT}")) =>
        {
            json!([])
        }
        "/api/workspace/v1/messenger/messages/"
            if review.unread_anchor && query.contains("read=false") =>
        {
            assert!(query.contains("sort_dir=asc") && query.contains("page_limit=1"));
            let mut row = own_message();
            row["read"] = json!(false);
            row["source_name"] = json!("native");
            json!([row])
        }
        "/api/workspace/v1/messenger/messages/" => {
            if review.protected {
                let ciphertext = review.protected_ciphertext.lock().unwrap();
                let messages: Vec<_> = ciphertext.iter().map(|ciphertext| {
                    let mut row = own_message();
                    row["author_uuid"] = json!(A);
                    row["payload"] = json!({"kind":"e2ee", "key_uuid":protection::CHAT_KEY, "content":ciphertext});
                    row
                }).collect();
                json!(messages)
            } else if review.calls.is_some() && user == A {
                let mut row = own_message();
                row["payload"] = json!({"kind":"call","meet_uuid":workspace_calls::MEET});
                json!([row])
            } else if user == A {
                json!([own_message(), foreign_message(), attachment_message()])
            } else {
                json!([own_message(), foreign_message()])
            }
        }
        path if path.ends_with(CHAT_MESSAGE) => match method {
            "GET" => own_message(),
            "PUT" if user == A => {
                let mut row = own_message();
                assert_eq!(payload["payload"]["kind"], "markdown");
                row["payload"] = payload["payload"].clone();
                row["updated_at"] = json!("2026-10-14T12:10:00Z");
                row
            }
            "DELETE" if user == A => return ("204 No Content", Value::Null),
            _ => return ("403 Forbidden", Value::Null),
        },
        path if path.ends_with(FOREIGN_CHAT_MESSAGE) => foreign_message(),
        path if path.ends_with(MEDIA_MESSAGE) && user == A => attachment_message(),
        path if review.protected && path.starts_with("/api/workspace/v1/messenger/messages/") => {
            return ("404 Not Found", Value::Null);
        }
        "/api/workspace/v1/messenger/files/" if method == "POST" && user == A => {
            let payload = payload.as_str().unwrap();
            assert!(payload.contains("hello"));
            let is_chat = payload.contains("name=\"stream_uuid\"");
            return (
                "201 Created",
                if is_chat {
                    file(UPLOADED_CHAT_FILE, "chat.bin", Some(CHAT))
                } else {
                    file(UPLOADED_MAIL_FILE, "mail.bin", None)
                },
            );
        }
        path if path.ends_with(MEDIA_FILE) && user == A => file(MEDIA_FILE, "fixture.bin", None),
        path if path.ends_with(UPLOADED_MAIL_FILE) && user == A => {
            file(UPLOADED_MAIL_FILE, "mail.bin", None)
        }
        "/api/workspace/v1/messenger/message_reactions/" => match method {
            "GET" => json!([]),
            "POST" if user == A => {
                assert_eq!(payload["message_uuid"], CHAT_MESSAGE);
                assert_eq!(payload["emoji_name"], "thumbs_up");
                return (
                    "201 Created",
                    json!({"uuid":REACTION,"project_id":PROJECT,"user_uuid":user,"message_uuid":CHAT_MESSAGE,"emoji_name":"thumbs_up"}),
                );
            }
            _ => return ("403 Forbidden", Value::Null),
        },
        path if path.ends_with(&format!("/users/{A}/actions/avatar_upload/invoke"))
            && method == "POST"
            && user == A =>
        {
            assert!(payload.as_str().unwrap().contains("GIF89aNewAlice"));
            review.avatar_updated.store(true, Ordering::SeqCst);
            return ("503 Service Unavailable", Value::Null);
        }
        path if path.ends_with(&format!("/users/{B}")) && user == A => {
            json!({"uuid":B,"username":"Bob","email":"bob@example.test","status":"active","status_text":"Доступен"})
        }
        path if path.ends_with(user) => {
            if review.avatar_unavailable.load(Ordering::SeqCst) {
                return ("503 Service Unavailable", Value::Null);
            }
            let avatar = (!review.avatar_removed.load(Ordering::SeqCst)).then(|| {
                format!(
                    "urn:image:{}",
                    match user {
                        A if review.avatar_updated.load(Ordering::SeqCst) => AVATAR_A_NEW,
                        A => AVATAR_A,
                        _ => AVATAR_B,
                    }
                )
            });
            json!({"uuid":user,"username":label,"email":"member@example.test","status":"active","status_text":label,"avatar":avatar})
        }
        "/api/workspace/v1/external_accounts/" => {
            json!([{"uuid":MAILBOX,"project_id":PROJECT,"provider":"imap_smtp","settings":{"email":"member@example.test"},"capabilities":["mail"],"disabled":false,"status":"active"}])
        }
        path if path.ends_with(MAILBOX) => {
            json!({"uuid":MAILBOX,"project_id":PROJECT,"provider":"imap_smtp","settings":{"email":"member@example.test"},"capabilities":["mail"],"disabled":false,"status":"active"})
        }
        "/api/workspace/v1/mail/folders/" => {
            json!([
                {"uuid":FOLDER,"project_id":PROJECT,"name":label,"kind":"inbox","unread_count":1},
                {"uuid":DRAFTS,"project_id":PROJECT,"external_account_uuid":MAILBOX,"name":"Drafts","kind":"drafts","unread_count":0}
            ])
        }
        "/api/workspace/v1/mail/messages/" => json!([message()]),
        path if path.ends_with(rich_mail::MESSAGE) && user == A => review.rich.message(),
        path if path.ends_with(rich_mail::RASTER) && user == A => review.rich.raster_metadata(),
        path if path.ends_with(MESSAGE) => message(),
        path if path.ends_with(&format!("/{MESSAGE}/actions/read/invoke")) && method == "POST" => {
            let mut row = message();
            row["read"] = json!(true);
            row
        }
        "/api/workspace/v1/calendar/calendars/" => {
            json!([{"uuid":CALENDAR,"name":label,"primary":true,"read_only":false,"project_id":PROJECT}])
        }
        "/api/workspace/v1/calendar/events/" => json!([event()]),
        path if path.ends_with(EVENT) => event(),
        _ => return ("503 Service Unavailable", Value::Null),
    };
    ("200 OK", body)
}

/// Переход использует первую серверную строку и не ставит отметку прочтения.
#[tokio::test]
async fn first_unread_opens_the_confirmed_row_without_marking_it_read() {
    let remote = Arc::new(FixtureReviewState {
        unread_anchor: true,
        ..Default::default()
    });
    let (origin, server, writes) =
        serve_sections_with_state(FixtureDelays::default(), remote).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let selected = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let chat = profile
        .open_chat_conversation(
            selected.owner,
            selected.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let anchor = chat.focus_first_unread().await.unwrap().unwrap();
    assert_eq!(
        (anchor.message_id.as_str(), anchor.topic_id.as_str()),
        (CHAT_MESSAGE, TOPIC)
    );
    assert!(anchor.in_window);
    assert!(
        chat.next()
            .await
            .unwrap()
            .unwrap()
            .rows
            .iter()
            .any(|row| row.id == CHAT_MESSAGE)
    );
    assert!(writes.lock().unwrap().is_empty());
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Открывает HTML-черновики только по GET черновика и проверяет точный ящик.
#[tokio::test]
async fn reopens_html_and_local_drafts_for_reading_without_edit_handles() {
    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "bob", None).await;
    for (id, mailbox) in [(HTML_DRAFT, Some(MAILBOX)), (LOCAL_DRAFT, None)] {
        let draft = profile
            .reopen_mail_draft(
                session.owner.clone(),
                session.generation,
                mailbox.map(str::to_owned),
                id.into(),
            )
            .await
            .unwrap();
        assert_eq!(draft.id, id);
        assert_eq!(draft.mailbox_id.as_deref(), mailbox);
        assert_eq!(draft.folder_id, DRAFTS);
        assert_eq!(draft.fields.body.trim(), "Visible body");
        assert_eq!(draft.attachment_count, 1);
        assert!(draft.has_rich_body);
        assert!(!draft.can_send);
        assert!(draft.reference.is_none());
    }
    assert!(matches!(
        profile
            .reopen_mail_draft(session.owner, session.generation, None, HTML_DRAFT.into())
            .await,
        Err(crate::sections::SectionWriteError::NotFound)
    ));
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Проверяет подтверждение входа с ожидаемым OTP и проектом.
async fn sign_in(
    profile: &WorkspaceProfile,
    origin: &str,
    login: &str,
    otp: Option<String>,
) -> SessionSnapshot {
    let attempt = profile
        .begin_login(origin.into(), login.into(), "fixture".into(), otp)
        .await
        .unwrap();
    assert_eq!(attempt.projects[0].id, PROJECT);
    profile
        .complete_login(attempt.id, PROJECT.into())
        .await
        .unwrap()
}

/// Проверяет Core-профиль, изоляцию трёх разделов, восстановление и отзыв одного входа.
#[tokio::test]
async fn sections_use_the_confirmed_owner_before_and_after_restore() {
    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let secrets = Arc::new(TestSecrets::default());
    let profile = open_fixture(directory.path(), secrets.clone());
    let sessions = profile.subscribe_to_sessions().unwrap();
    assert_eq!(sessions.next().await, Some(vec![]));
    profile.restore().await.unwrap();
    assert_eq!(
        profile
            .begin_login(origin.clone(), "alice".into(), "fixture".into(), None)
            .await,
        Err(LoginError::OtpRequired)
    );
    assert_eq!(
        profile
            .begin_login(
                origin.clone(),
                "alice".into(),
                "fixture".into(),
                Some("wrong".into())
            )
            .await,
        Err(LoginError::InvalidOtp)
    );
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let bob = sign_in(&profile, &origin, "bob", None).await;
    for session in [&alice, &bob, &alice] {
        profile
            .save_preferred_account(session.owner.clone(), session.generation)
            .await
            .unwrap();
        assert_eq!(
            profile.preferred_account().await.unwrap(),
            Some(session.owner.account_id.clone())
        );
    }

    for (session, expected) in [(&alice, "Alice"), (&bob, "Bob")] {
        let owner = session.owner.clone();
        let generation = session.generation;
        let catalog = profile
            .subscribe_to_chat_catalog(owner.clone(), generation)
            .unwrap();
        let rows = timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = catalog.next().await.unwrap();
                if snapshot.status == ChatCatalogStatus::Ready {
                    break snapshot.rows.unwrap();
                }
                assert_ne!(snapshot.status, ChatCatalogStatus::Failed);
            }
        })
        .await
        .unwrap();
        assert_eq!(rows[0].title, expected);
        catalog.stop();
        assert!(catalog.next().await.is_none());
        let conversation = profile
            .open_chat_conversation(owner.clone(), generation, CHAT.into(), Some(TOPIC.into()))
            .await
            .unwrap();
        let history = conversation.next().await.unwrap().unwrap();
        assert_eq!(history.rows[0].body.as_deref(), Some(expected));
        assert!(history.composer_available);
        let prepared = conversation
            .send_text(format!("From {expected}"))
            .await
            .unwrap();
        let updated = timeout(Duration::from_secs(5), conversation.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            updated
                .rows
                .iter()
                .any(|row| row.id == prepared && row.delivery == ChatMessageDelivery::Waiting)
        );
        conversation.stop();
        assert_eq!(
            profile
                .load_own_profile(owner.clone(), generation)
                .await
                .unwrap()
                .display_name,
            expected
        );
        assert_eq!(
            profile
                .load_mail_folders(owner.clone(), generation)
                .await
                .unwrap()[0]
                .title,
            expected
        );
        let page = profile
            .load_mail_folder(owner.clone(), generation, FOLDER.into(), None)
            .await
            .unwrap();
        assert_eq!(page.rows[0].subject, expected);
        let senders = profile
            .load_mail_senders(owner.clone(), generation)
            .await
            .unwrap();
        assert_eq!(senders[0].drafts_folder_id, DRAFTS);
        let reply = profile
            .prepare_mail_reply(
                owner.clone(),
                generation,
                FOLDER.into(),
                MESSAGE.into(),
                MAILBOX.into(),
                MailReplyMode::Reply,
            )
            .await
            .unwrap();
        assert_eq!(reply.reply_to_id.as_deref(), Some(MESSAGE));
        assert_eq!(reply.subject, format!("Re: {expected}"));
        assert_eq!(reply.to_addresses, ["sender@example.test"]);
        assert_eq!(
            profile
                .load_mail_message(owner.clone(), generation, FOLDER.into(), MESSAGE.into())
                .await
                .unwrap()
                .body,
            expected
        );
        let day = profile
            .load_calendar_day(owner.clone(), generation, FROM.into(), TO.into())
            .await
            .unwrap();
        assert_eq!(day[0].title, expected);
        assert_eq!(
            profile
                .load_calendar_event(owner, generation, CALENDAR.into(), EVENT.into())
                .await
                .unwrap()
                .unwrap()
                .title,
            expected
        );
    }

    profile.shutdown().await.unwrap();
    drop(profile);
    let restored = open_fixture(directory.path(), secrets);
    let sessions = restored.subscribe_to_sessions().unwrap();
    restored.restore().await.unwrap();
    let snapshot = sessions.next().await.unwrap();
    assert_eq!(
        restored.preferred_account().await.unwrap(),
        Some(alice.owner.account_id.clone())
    );
    let active_alice = snapshot
        .iter()
        .find(|entry| entry.owner == alice.owner)
        .unwrap();
    let active_bob = snapshot
        .iter()
        .find(|entry| entry.owner == bob.owner)
        .unwrap();
    restored
        .logout(active_alice.owner.clone(), active_alice.generation)
        .await
        .unwrap();
    assert_eq!(
        restored
            .load_mail_folders(active_alice.owner.clone(), active_alice.generation)
            .await,
        Err(SectionReadError::StaleSession)
    );
    assert_eq!(
        restored
            .load_mail_folders(active_bob.owner.clone(), active_bob.generation)
            .await
            .unwrap()[0]
            .title,
        "Bob"
    );
    restored.shutdown().await.unwrap();
    server.abort();
}

/// Черновик обычной темы переживает переключение, отправку старой версии и перезапуск.
#[tokio::test]
async fn restores_chat_draft_with_owner_and_preserves_a_newer_edit() {
    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let secrets = Arc::new(TestSecrets::default());
    let profile = open_fixture(directory.path(), secrets.clone());
    profile.restore().await.unwrap();
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let bob = sign_in(&profile, &origin, "bob", None).await;
    let open = |profile: Arc<WorkspaceProfile>, session: SessionSnapshot| async move {
        profile
            .open_chat_conversation(
                session.owner,
                session.generation,
                CHAT.into(),
                Some(TOPIC.into()),
            )
            .await
            .unwrap()
    };

    let viewer = open(profile.clone(), alice.clone()).await;
    let first = viewer.save_text_draft("Alice".into(), None).await.unwrap();
    let next = viewer
        .save_text_draft("Alice edited".into(), Some(first.clone()))
        .await
        .unwrap();
    assert_eq!(next.id, first.id);
    assert!(next.version > first.version);
    assert_eq!(
        viewer
            .send_text_with_draft("   ".into(), next.clone())
            .await,
        Err(crate::sections::SectionWriteError::InvalidInput)
    );
    assert_eq!(viewer.load_text_draft().await.unwrap(), Some(next.clone()));
    viewer
        .send_text_with_draft(first.text.clone(), first)
        .await
        .unwrap();
    viewer.stop();
    assert_eq!(
        viewer.load_text_draft().await,
        Err(SectionReadError::StaleSession)
    );
    let other_chat = profile
        .open_chat_conversation(
            alice.owner.clone(),
            alice.generation,
            ALT_CHAT.into(),
            Some(ALT_TOPIC.into()),
        )
        .await
        .unwrap();
    assert!(other_chat.load_text_draft().await.unwrap().is_none());
    let other_draft = other_chat
        .save_text_draft("Другой канал".into(), None)
        .await
        .unwrap();
    assert_ne!(other_draft.id, next.id);
    other_chat.stop();

    profile
        .save_preferred_account(bob.owner.clone(), bob.generation)
        .await
        .unwrap();
    let viewer = open(profile.clone(), bob.clone()).await;
    assert!(viewer.load_text_draft().await.unwrap().is_none());
    viewer.save_text_draft("Bob".into(), None).await.unwrap();
    viewer.stop();
    profile
        .save_preferred_account(alice.owner.clone(), alice.generation)
        .await
        .unwrap();
    let viewer = open(profile.clone(), alice.clone()).await;
    assert_eq!(viewer.load_text_draft().await.unwrap(), Some(next.clone()));
    viewer.stop();
    profile.shutdown().await.unwrap();
    drop(profile);

    let restored = open_fixture(directory.path(), secrets);
    let sessions = restored.subscribe_to_sessions().unwrap();
    restored.restore().await.unwrap();
    let accounts = sessions.next().await.unwrap();
    let alice = accounts
        .iter()
        .find(|account| account.owner == alice.owner)
        .unwrap()
        .clone();
    let viewer = open(restored.clone(), alice.clone()).await;
    assert_eq!(viewer.load_text_draft().await.unwrap(), Some(next.clone()));
    viewer
        .send_text_with_draft(next.text.clone(), next)
        .await
        .unwrap();
    let saved = viewer.load_text_draft().await.unwrap();
    assert!(saved.is_none_or(|draft| draft.text.is_empty()));
    viewer.stop();
    let other_chat = restored
        .open_chat_conversation(
            alice.owner,
            alice.generation,
            ALT_CHAT.into(),
            Some(ALT_TOPIC.into()),
        )
        .await
        .unwrap();
    assert_eq!(
        other_chat.load_text_draft().await.unwrap(),
        Some(other_draft)
    );
    other_chat.stop();
    let bob = accounts
        .iter()
        .find(|account| account.owner == bob.owner)
        .unwrap()
        .clone();
    let viewer = open(restored.clone(), bob).await;
    assert_eq!(viewer.load_text_draft().await.unwrap().unwrap().text, "Bob");
    viewer.stop();
    restored.shutdown().await.unwrap();
    server.abort();
}

/// Подтверждает действия в открытой теме, запрет чужой правки и отзыв старого входа.
#[tokio::test]
async fn chat_actions_respect_the_owner_and_its_generation() {
    use crate::{ChatReactionToggle, sections::SectionWriteError};

    let (origin, server, writes) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let bob = sign_in(&profile, &origin, "bob", None).await;
    let open = |session: SessionSnapshot| {
        let profile = profile.clone();
        async move {
            profile
                .open_chat_conversation(
                    session.owner,
                    session.generation,
                    CHAT.into(),
                    Some(TOPIC.into()),
                )
                .await
                .unwrap()
        }
    };

    profile
        .save_preferred_account(alice.owner.clone(), alice.generation)
        .await
        .unwrap();
    let a = open(alice.clone()).await;
    let snapshot = a.next().await.unwrap().unwrap();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.id == CHAT_MESSAGE)
        .unwrap();
    assert!(row.can_reply && row.can_react && row.can_edit && row.can_delete);
    assert!(
        crate::chat_quick_reactions()
            .iter()
            .any(|reaction| reaction.emoji == "thumbs_up")
    );
    assert_eq!(
        a.toggle_reaction(CHAT_MESSAGE.into(), "thumbs_up".into())
            .await,
        Ok(ChatReactionToggle::Added)
    );
    let reply = a
        .reply_text(CHAT_MESSAGE.into(), "Ответ".into())
        .await
        .unwrap();
    let snapshot = a.next().await.unwrap().unwrap();
    let reply = snapshot.rows.iter().find(|row| row.id == reply).unwrap();
    assert_eq!(reply.delivery, ChatMessageDelivery::Waiting);
    assert_eq!(reply.display_body.as_deref(), Some("Ответ"));
    assert!(
        reply
            .body
            .as_ref()
            .unwrap()
            .starts_with("[Alice](urn:quote:")
    );
    assert_eq!(reply.quotes[0].source_id, CHAT_MESSAGE);
    assert_eq!(reply.quotes[0].author.as_deref(), Some("Alice"));
    assert_eq!(reply.quotes[0].excerpt.as_deref(), Some("Alice"));

    profile
        .save_preferred_account(bob.owner.clone(), bob.generation)
        .await
        .unwrap();
    let b = open(bob.clone()).await;
    let snapshot = b.next().await.unwrap().unwrap();
    let foreign = snapshot
        .rows
        .iter()
        .find(|row| row.id == FOREIGN_CHAT_MESSAGE)
        .unwrap();
    assert!(!foreign.own && !foreign.can_edit && !foreign.can_delete);
    assert_eq!(
        b.edit_text_message(
            FOREIGN_CHAT_MESSAGE.into(),
            "Shared".into(),
            None,
            "Чужая правка".into()
        )
        .await,
        Err(SectionWriteError::Denied)
    );
    assert_eq!(
        b.delete_text_message(FOREIGN_CHAT_MESSAGE.into()).await,
        Err(SectionWriteError::Denied)
    );
    assert_eq!(
        b.toggle_reaction(REACTION.into(), "thumbs_up".into()).await,
        Err(SectionWriteError::NotFound)
    );
    let reply = b
        .reply_text(FOREIGN_CHAT_MESSAGE.into(), "Без имени".into())
        .await
        .unwrap();
    let snapshot = b.next().await.unwrap().unwrap();
    let reply = snapshot.rows.iter().find(|row| row.id == reply).unwrap();
    assert_eq!(reply.display_body.as_deref(), Some("Без имени"));
    assert!(reply.body.as_ref().unwrap().starts_with("[…](urn:quote:"));
    assert_eq!(reply.quotes[0].source_id, FOREIGN_CHAT_MESSAGE);
    assert!(reply.quotes[0].author.is_none());
    assert_eq!(reply.quotes[0].excerpt.as_deref(), Some("Shared"));
    b.stop();

    profile
        .save_preferred_account(alice.owner.clone(), alice.generation)
        .await
        .unwrap();
    assert_eq!(
        a.edit_text_message(CHAT_MESSAGE.into(), "Old".into(), None, "Правка".into())
            .await,
        Err(SectionWriteError::Conflict)
    );
    a.edit_text_message(CHAT_MESSAGE.into(), "Alice".into(), None, "Правка".into())
        .await
        .unwrap();
    let snapshot = a.next().await.unwrap().unwrap();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.id == CHAT_MESSAGE)
        .unwrap();
    assert_eq!(row.body.as_deref(), Some("Правка"));
    assert!(row.updated_at.is_some());
    a.delete_text_message(CHAT_MESSAGE.into()).await.unwrap();
    assert_eq!(
        a.delete_text_message(CHAT_MESSAGE.into()).await,
        Err(SectionWriteError::UnknownOutcome)
    );
    let snapshot = a.next().await.unwrap().unwrap();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.id == CHAT_MESSAGE)
        .unwrap();
    assert!(row.deletion_pending && !row.can_delete);
    assert_eq!(
        *writes.lock().unwrap(),
        [
            ("POST".into(), A.into()),
            ("PUT".into(), A.into()),
            ("DELETE".into(), A.into())
        ]
    );

    profile
        .logout(alice.owner.clone(), alice.generation)
        .await
        .unwrap();
    let current_alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    assert_ne!(current_alice.generation, alice.generation);
    assert_eq!(
        a.toggle_reaction(FOREIGN_CHAT_MESSAGE.into(), "thumbs_up".into())
            .await,
        Err(SectionWriteError::StaleSession)
    );
    a.stop();
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Читает, загружает и сохраняет вложения через настоящий Core на локальном HTTPS.
#[tokio::test]
async fn media_attachments_bind_bytes_and_drafts_to_the_open_owner() {
    use crate::{AttachmentError, AttachmentStagingKind};

    let (origin, server, writes) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let bob = sign_in(&profile, &origin, "bob", None).await;
    let owner = alice.owner.clone();
    let generation = alice.generation;
    let chat = profile
        .open_chat_conversation(owner.clone(), generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let snapshot = chat.next().await.unwrap().unwrap();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.id == MEDIA_MESSAGE)
        .unwrap();
    assert_eq!(row.attachments[0].id, MEDIA_FILE);
    assert_eq!(row.display_body.as_deref(), Some("Файл"));
    assert!(row.own && !row.can_edit);
    assert_eq!(
        chat.edit_text_message(
            row.id.clone(),
            row.body.clone().unwrap(),
            row.updated_at.clone(),
            "Только текст".into()
        )
        .await,
        Err(crate::sections::SectionWriteError::Denied)
    );
    assert!(writes.lock().unwrap().is_empty());
    assert!(matches!(
        chat.open_attachment(CHAT_MESSAGE.into(), MEDIA_FILE.into())
            .await,
        Err(AttachmentError::NotFound)
    ));
    let chat_reader = chat
        .open_attachment(MEDIA_MESSAGE.into(), MEDIA_FILE.into())
        .await
        .unwrap();
    assert_eq!(chat_reader.info().unwrap().name, "fixture.bin");
    assert_eq!(chat_reader.read_chunk(2).unwrap(), b"he");
    assert_eq!(chat_reader.read_chunk(8).unwrap(), b"llo");
    assert!(chat_reader.read_chunk(1).unwrap().is_empty());

    let urn = format!("urn:file:{MEDIA_FILE}");
    let files = profile
        .list_mail_message_attachments(owner.clone(), generation, FOLDER.into(), MESSAGE.into())
        .await
        .unwrap();
    assert_eq!(files[0].id, urn);
    assert!(matches!(
        profile
            .mail_message_attachment_route(
                bob.owner.clone(),
                bob.generation,
                FOLDER.into(),
                MESSAGE.into(),
            )
            .unwrap()
            .open_attachment(urn.clone())
            .await,
        Err(AttachmentError::NotFound)
    ));
    let mail_route = profile
        .mail_message_attachment_route(owner.clone(), generation, FOLDER.into(), MESSAGE.into())
        .unwrap();
    let mail_reader = mail_route.open_attachment(urn.clone()).await.unwrap();
    assert_eq!(mail_reader.read_chunk(1).unwrap(), b"h");

    let foreign = profile
        .create_attachment_staging(
            bob.owner,
            bob.generation,
            "chat.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
        .unwrap();
    foreign.append_chunk(b"hello".to_vec()).unwrap();
    assert!(matches!(
        chat.upload_attachment(foreign.clone()).await,
        Err(AttachmentError::StaleSession)
    ));
    foreign.stop();
    let staged = profile
        .create_attachment_staging(
            owner.clone(),
            generation,
            "../chat.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
        .unwrap();
    assert_eq!(
        staged.append_chunk(vec![0; 65537]),
        Err(AttachmentError::InvalidInput)
    );
    staged.append_chunk(b"hello".to_vec()).unwrap();
    let canceled = profile
        .create_attachment_staging(
            owner.clone(),
            generation,
            "chat.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
        .unwrap();
    canceled.stop();
    assert!(matches!(
        chat.upload_attachment(canceled).await,
        Err(AttachmentError::Canceled)
    ));
    let file = chat.upload_attachment(staged).await.unwrap();
    assert_eq!(file.attachment_id(), UPLOADED_CHAT_FILE);
    let draft = chat.save_text_draft("Файл".into(), None).await.unwrap();
    let queued = chat
        .send_text_with_attachments("Файл".into(), vec![file.clone()], Some(draft))
        .await
        .unwrap();
    assert!(
        chat.load_text_draft()
            .await
            .unwrap()
            .is_none_or(|draft| draft.text.is_empty())
    );
    let snapshot = chat.next().await.unwrap().unwrap();
    let row = snapshot.rows.iter().find(|row| row.id == queued).unwrap();
    assert_eq!(row.attachments[0].id, UPLOADED_CHAT_FILE);
    assert_eq!(row.display_body.as_deref(), Some("Файл"));
    assert_eq!(
        chat.send_text_with_attachments("Повтор".into(), vec![file.clone()], None)
            .await,
        Err(AttachmentError::Conflict)
    );
    file.discard().await.unwrap();

    let reopen = |profile: Arc<WorkspaceProfile>, owner: OwnerContext| async move {
        profile
            .reopen_mail_draft(owner, generation, Some(MAILBOX.into()), MEDIA_DRAFT.into())
            .await
            .unwrap()
    };
    let first = reopen(profile.clone(), owner.clone()).await;
    let stage = profile
        .create_attachment_staging(
            owner.clone(),
            generation,
            "mail.bin".into(),
            None,
            AttachmentStagingKind::Mail,
        )
        .unwrap();
    stage.append_chunk(b"hello".to_vec()).unwrap();
    let revision = profile
        .add_mail_draft_attachment(owner.clone(), generation, first.reference.unwrap(), stage)
        .await
        .unwrap();
    let attached = reopen(profile.clone(), owner.clone()).await;
    assert!(attached.can_send && attached.reference.is_some());
    assert_eq!(attached.attachment_count, 1);
    let mut fields = attached.fields;
    fields.subject = "Другая тема".into();
    let updated = profile
        .update_mail_draft(owner.clone(), generation, revision.clone(), fields)
        .await
        .unwrap();
    let files = profile
        .list_mail_draft_attachments(
            owner.clone(),
            generation,
            Some(MAILBOX.into()),
            DRAFTS.into(),
            MEDIA_DRAFT.into(),
        )
        .await
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "mail.bin");
    assert!(matches!(
        profile
            .mail_draft_attachment_route(
                owner.clone(),
                generation,
                Some(MAILBOX.into()),
                FOLDER.into(),
                MEDIA_DRAFT.into(),
            )
            .unwrap()
            .open_attachment(files[0].id.clone())
            .await,
        Err(AttachmentError::NotFound)
    ));
    let draft_route = profile
        .mail_draft_attachment_route(
            owner.clone(),
            generation,
            Some(MAILBOX.into()),
            DRAFTS.into(),
            MEDIA_DRAFT.into(),
        )
        .unwrap();
    let draft_reader = draft_route
        .open_attachment(files[0].id.clone())
        .await
        .unwrap();
    assert_eq!(draft_reader.read_chunk(2).unwrap(), b"he");
    assert!(matches!(
        mail_route.open_attachment(urn.clone()).await,
        Err(AttachmentError::Busy)
    ));
    assert!(matches!(
        profile
            .remove_mail_draft_attachment(owner.clone(), generation, revision, files[0].id.clone())
            .await,
        Err(AttachmentError::Conflict)
    ));
    profile
        .remove_mail_draft_attachment(owner.clone(), generation, updated, files[0].id.clone())
        .await
        .unwrap();
    assert_eq!(
        draft_reader.read_chunk(3),
        Err(AttachmentError::StaleSession)
    );
    assert!(matches!(
        draft_route.open_attachment(files[0].id.clone()).await,
        Err(AttachmentError::NotFound)
    ));
    assert_eq!(
        reopen(profile.clone(), owner.clone())
            .await
            .attachment_count,
        0
    );

    let second_reader = mail_route.open_attachment(urn).await.unwrap();
    mail_route.stop();
    assert_eq!(
        second_reader.read_chunk(1),
        Err(AttachmentError::StaleSession)
    );
    profile.logout(owner, generation).await.unwrap();
    assert_eq!(
        mail_reader.read_chunk(4),
        Err(AttachmentError::StaleSession)
    );
    assert_eq!(chat_reader.info(), Err(AttachmentError::StaleSession));
    {
        let writes = writes.lock().unwrap();
        assert_eq!(
            writes
                .iter()
                .filter(|(method, user)| method == "POST" && user == A)
                .count(),
            2
        );
        assert_eq!(
            writes
                .iter()
                .filter(|(method, user)| method == "PUT" && user == A)
                .count(),
            3
        );
        assert!(!writes.iter().any(|(method, _)| method == "DELETE"));
    }
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Прерывает подготовку сверх размера и не даёт отправить уже накопленную часть файла.
#[tokio::test]
async fn oversize_staging_releases_slot_without_reusing_a_truncated_file() {
    use crate::{AttachmentError, AttachmentStagingKind};
    use workspace_core::messenger::files::MAX_ATTACHMENT_UPLOAD_BYTES;

    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let owner = sign_in(&profile, &origin, "bob", None).await;
    let start = || {
        profile.create_attachment_staging(
            owner.owner.clone(),
            owner.generation,
            "chat.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
    };
    let first = start().unwrap();
    let second = start().unwrap();
    assert!(matches!(start(), Err(AttachmentError::Busy)));
    let chunk = vec![1; 64 * 1024];
    for _ in 0..(MAX_ATTACHMENT_UPLOAD_BYTES / chunk.len()) {
        first.append_chunk(chunk.clone()).unwrap();
    }
    assert_eq!(first.append_chunk(vec![1]), Err(AttachmentError::TooLarge));
    assert_eq!(first.append_chunk(vec![1]), Err(AttachmentError::Canceled));
    assert!(start().is_ok());
    second.stop();
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Отменяет фактически начатую загрузку при закрытии карточки того же входа.
#[tokio::test]
async fn closing_mail_route_cancels_the_download_and_releases_budget() {
    use crate::AttachmentError;

    let delays = FixtureDelays::default();
    let (origin, server, _) = serve_sections_with_delays(delays.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let route = || {
        profile
            .mail_message_attachment_route(
                session.owner.clone(),
                session.generation,
                FOLDER.into(),
                MESSAGE.into(),
            )
            .unwrap()
    };
    let urn = format!("urn:file:{MEDIA_FILE}");
    let other = route();
    let retained = other.open_attachment(urn.clone()).await.unwrap();
    let current = route();
    let (waiting, resume) = delay_fixture_request(
        &delays,
        format!("/api/workspace/v1/messenger/files/{MEDIA_FILE}/actions/download"),
    );
    let pending = tokio::spawn({
        let current = current.clone();
        let urn = urn.clone();
        async move { current.open_attachment(urn).await }
    });
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        route().open_attachment(urn.clone()).await,
        Err(AttachmentError::Busy)
    ));
    current.stop();
    assert!(matches!(
        timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap(),
        Err(AttachmentError::StaleSession)
    ));
    assert!(matches!(
        current.open_attachment(urn.clone()).await,
        Err(AttachmentError::StaleSession)
    ));
    // Бюджет вернулся, пока сервер ещё не прислал ответ отменённому запросу.
    let replacement = route();
    let reader = replacement.open_attachment(urn).await.unwrap();
    assert_eq!(reader.read_chunk(8).unwrap(), b"hello");
    assert_eq!(retained.read_chunk(8).unwrap(), b"hello");
    resume.send(()).unwrap();
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Отзывает уже выданный оригинал после удаления подтверждённого внешнего ящика.
#[tokio::test]
async fn deleted_mailbox_revokes_open_message_reader_and_releases_budget() {
    use crate::AttachmentError;
    use workspace_core::mail::{MailChange, MailChangeKind, MailResource};

    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let owner = session.owner.clone();
    let generation = session.generation;
    let services = profile.services().unwrap();
    let budget = services.mail_downloads.available_permits() as u32;
    let route = profile
        .mail_message_attachment_route(owner.clone(), generation, FOLDER.into(), MESSAGE.into())
        .unwrap();
    let urn = format!("urn:file:{MEDIA_FILE}");
    let reader = route.open_attachment(urn.clone()).await.unwrap();
    assert_eq!(reader.read_chunk(1).unwrap(), b"h");
    assert_eq!(
        services.mail_downloads.available_permits() as u32,
        budget - 1
    );

    let mailbox = MAILBOX.parse().unwrap();
    services
        .sync
        .apply(
            &owner.into(),
            SessionGeneration(generation),
            SOURCE_ID,
            Event::MailChanged {
                cursor: Cursor {
                    epoch_generation: "fixture".into(),
                    epoch_version: 1,
                },
                change: MailChange {
                    resource: MailResource::Mailbox,
                    id: mailbox,
                    kind: MailChangeKind::Deleted,
                    folder_id: None,
                    mailbox_id: Some(mailbox),
                },
            },
        )
        .unwrap();
    let permits = timeout(
        Duration::from_secs(5),
        services.mail_downloads.acquire_many(budget),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reader.read_chunk(1), Err(AttachmentError::StaleSession));
    assert!(matches!(
        route.open_attachment(urn).await,
        Err(AttachmentError::StaleSession)
    ));
    drop(permits);
    drop(services);
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Закрытый профиль не принимает сообщение из уже начавшейся сверки темы.
#[tokio::test]
async fn profile_shutdown_during_attachment_destination_check_prevents_enqueue() {
    use crate::{AttachmentError, AttachmentStagingKind};
    use workspace_core::storage::HistoryScope;

    let delays = FixtureDelays::default();
    let (origin, server, _) = serve_sections_with_delays(delays.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let owner = session.owner.clone();
    let generation = session.generation;
    let chat = profile
        .open_chat_conversation(owner.clone(), generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let staged = profile
        .create_attachment_staging(
            owner.clone(),
            generation,
            "chat.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
        .unwrap();
    staged.append_chunk(b"hello".to_vec()).unwrap();
    let file = chat.upload_attachment(staged).await.unwrap();
    let services = profile.services().unwrap();
    let (waiting, resume) = delay_fixture_request(
        &delays,
        format!("/api/workspace/v1/messenger/streams/{CHAT}"),
    );
    let pending = tokio::spawn(async move {
        chat.send_text_with_attachments("Закрытый экран".into(), vec![file], None)
            .await
    });
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(5), profile.shutdown())
        .await
        .unwrap()
        .unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap(),
        Err(AttachmentError::StaleSession)
    );
    assert!(
        services
            .sync
            .outbox(
                &owner.into(),
                SessionGeneration(generation),
                HistoryScope {
                    stream_id: CHAT.parse().unwrap(),
                    topic_id: Some(TOPIC.parse().unwrap())
                }
            )
            .unwrap()
            .is_empty()
    );
    server.abort();
}

/// Отмена первого ожидания и потеря ответа не приводят ко второму переключению темы.
#[tokio::test]
async fn set_done_serializes_verification_and_survives_canceled_waiter() {
    use crate::chat_catalog::details::ChatTopicAction;

    let delays = FixtureDelays::default();
    let review = Arc::<FixtureReviewState>::default();
    let (origin, server, writes) = serve_sections_with_state(delays.clone(), review.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let (waiting, resume) = delay_fixture_request(
        &delays,
        format!("/api/workspace/v1/messenger/stream_topics/{TOPIC}/actions/toggle_done/invoke"),
    );
    let command = |profile: Arc<WorkspaceProfile>, owner, generation| async move {
        profile
            .update_chat_topic(
                owner,
                generation,
                CHAT.into(),
                TOPIC.into(),
                ChatTopicAction::SetDone { done: true },
            )
            .await
    };
    let first = tokio::spawn(command(
        profile.clone(),
        session.owner.clone(),
        session.generation,
    ));
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    first.abort();
    let mut second = tokio::spawn(command(profile.clone(), session.owner, session.generation));
    assert!(
        timeout(Duration::from_millis(50), &mut second)
            .await
            .is_err()
    );
    resume.send(()).unwrap();
    timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(review.topic_done.load(Ordering::SeqCst));
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        [("POST".into(), A.into())]
    );
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Подтверждённое завершение обновляет открытый каталог, даже если исходный экран отменил запрос.
#[tokio::test]
async fn canceled_set_done_reconciles_catalog_without_another_command() {
    use crate::chat_catalog::details::ChatTopicAction;

    let delays = FixtureDelays::default();
    let review = Arc::<FixtureReviewState>::default();
    let (origin, server, writes) = serve_sections_with_state(delays.clone(), review).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let catalog = profile
        .subscribe_to_chat_catalog(session.owner.clone(), session.generation)
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while catalog.next().await.unwrap().status != ChatCatalogStatus::Ready {}
    })
    .await
    .unwrap();
    let (waiting, resume) = delay_fixture_request(
        &delays,
        format!("/api/workspace/v1/messenger/stream_topics/{TOPIC}/actions/toggle_done/invoke"),
    );
    let first = tokio::spawn({
        let profile = profile.clone();
        async move {
            profile
                .update_chat_topic(
                    session.owner,
                    session.generation,
                    CHAT.into(),
                    TOPIC.into(),
                    ChatTopicAction::SetDone { done: true },
                )
                .await
        }
    });
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    first.abort();
    resume.send(()).unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = catalog.next().await.unwrap();
            if snapshot
                .rows
                .iter()
                .flatten()
                .flat_map(|chat| &chat.topics)
                .any(|topic| topic.id == TOPIC && topic.is_done)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        [("POST".into(), A.into())]
    );
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Проецирует только поля проверенной карточки собеседника без запросов к постороннему владельцу.
#[tokio::test]
async fn peer_details_reads_the_confirmed_peer_profile() {
    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let alice = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let peer = profile
        .load_chat_details(alice.owner, alice.generation, PEER_CHAT.into())
        .await
        .unwrap();
    assert_eq!(peer.direct_peer_id.as_deref(), Some(B));
    assert_eq!(peer.peer_email.as_deref(), Some("bob@example.test"));
    assert_eq!(peer.peer_status.as_deref(), Some("Доступен"));
    assert_eq!(peer.peer_presence, Some(crate::OwnProfilePresence::Active));
    assert!(peer.topics.is_empty() && peer.members.is_empty());
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Проверяет формат до POST и после неизвестного результата получает новый снимок через GET.
#[tokio::test]
async fn own_avatar_unknown_upload_reconciles_without_resending() {
    use crate::{
        own_profile::validate_own_avatar_photo,
        sections::{SectionReadError, SectionWriteError},
    };

    let review = Arc::<FixtureReviewState>::default();
    let (origin, server, writes) =
        serve_sections_with_state(FixtureDelays::default(), review.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let invalid = b"not an image".to_vec();
    assert_eq!(
        validate_own_avatar_photo(invalid.clone()),
        Err(SectionWriteError::InvalidInput)
    );
    assert_eq!(
        profile
            .update_own_avatar(session.owner.clone(), session.generation, Some(invalid))
            .await,
        Err(SectionWriteError::InvalidInput)
    );
    assert!(writes.lock().unwrap().is_empty());
    let load = || profile.load_own_avatar(session.owner.clone(), session.generation);
    assert_eq!(load().await.unwrap().as_deref(), Some(&b"GIF89aAlice"[..]));
    let photo = b"GIF89aNewAlice".to_vec();
    validate_own_avatar_photo(photo.clone()).unwrap();
    assert_eq!(
        profile
            .update_own_avatar(session.owner.clone(), session.generation, Some(photo))
            .await,
        Err(SectionWriteError::UnknownOutcome)
    );
    assert_eq!(
        load().await.unwrap().as_deref(),
        Some(&b"GIF89aNewAlice"[..])
    );
    let refresh = || profile.refresh_own_avatar(session.owner.clone(), session.generation);
    review.avatar_unavailable.store(true, Ordering::SeqCst);
    assert_eq!(refresh().await, Err(SectionReadError::Unavailable));
    review.avatar_unavailable.store(false, Ordering::SeqCst);
    assert_eq!(
        refresh().await.unwrap().as_deref(),
        Some(&b"GIF89aNewAlice"[..])
    );
    assert_eq!(
        writes
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == "POST")
            .count(),
        1
    );
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Не ставит пересылку в очередь, если экран или профиль закрылись во время финальной HTTP-проверки.
#[tokio::test]
async fn forwarding_checks_route_and_profile_at_commit() {
    use crate::sections::SectionWriteError;
    use workspace_core::storage::HistoryScope;

    for shutdown in [false, true] {
        let delays = FixtureDelays::default();
        let (origin, server, _) = serve_sections_with_delays(delays.clone()).await;
        let directory = tempfile::tempdir().unwrap();
        let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
        profile.restore().await.unwrap();
        let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
        let catalog = profile
            .subscribe_to_chat_catalog(session.owner.clone(), session.generation)
            .unwrap();
        timeout(Duration::from_secs(5), async {
            while catalog.next().await.unwrap().status != ChatCatalogStatus::Ready {}
        })
        .await
        .unwrap();
        let chat = profile
            .open_chat_conversation(
                session.owner.clone(),
                session.generation,
                CHAT.into(),
                Some(TOPIC.into()),
            )
            .await
            .unwrap();
        let services = profile.services().unwrap();
        let (waiting, resume) = delay_fixture_request(
            &delays,
            format!("/api/workspace/v1/messenger/stream_topics/{ALT_TOPIC}"),
        );
        let pending = tokio::spawn({
            let chat = chat.clone();
            async move {
                chat.forward_message(CHAT_MESSAGE.into(), ALT_CHAT.into(), Some(ALT_TOPIC.into()))
                    .await
            }
        });
        timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        if shutdown {
            profile.shutdown().await.unwrap();
        } else {
            chat.stop();
        }
        resume.send(()).unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), pending)
                .await
                .unwrap()
                .unwrap(),
            Err(SectionWriteError::StaleSession)
        );
        assert!(
            services
                .sync
                .outbox(
                    &session.owner.into(),
                    SessionGeneration(session.generation),
                    HistoryScope {
                        stream_id: ALT_CHAT.parse().unwrap(),
                        topic_id: Some(ALT_TOPIC.parse().unwrap())
                    }
                )
                .unwrap()
                .is_empty()
        );
        if !shutdown {
            profile.shutdown().await.unwrap();
        }
        server.abort();
    }
}

/// Просроченное фото ждёт REST, сохраняется при сбое и исчезает после подтверждённого сброса.
#[tokio::test]
async fn own_avatar_waits_for_refresh_before_returning_cached_bytes() {
    use workspace_core::sync::AvatarUpdate;

    let delays = FixtureDelays::default();
    let review = Arc::<FixtureReviewState>::default();
    let (origin, server, _) = serve_sections_with_state(delays.clone(), review.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let load = |profile: Arc<WorkspaceProfile>, owner, generation| async move {
        profile.load_own_avatar(owner, generation).await
    };
    assert_eq!(
        load(profile.clone(), session.owner.clone(), session.generation)
            .await
            .unwrap()
            .as_deref(),
        Some(&b"GIF89aAlice"[..])
    );
    let services = profile.services().unwrap();
    let invalidate = |version| {
        services
            .sync
            .apply(
                &session.owner.clone().into(),
                SessionGeneration(session.generation),
                SOURCE_ID,
                Event::UserUpdated {
                    cursor: Cursor {
                        epoch_generation: "fixture".into(),
                        epoch_version: version,
                    },
                    user_id: A.parse().unwrap(),
                    avatar: AvatarUpdate::Reconcile,
                    sidebar: None,
                },
            )
            .unwrap();
    };
    invalidate(1);
    review.avatar_unavailable.store(true, Ordering::SeqCst);
    assert_eq!(
        load(profile.clone(), session.owner.clone(), session.generation)
            .await
            .unwrap()
            .as_deref(),
        Some(&b"GIF89aAlice"[..])
    );

    invalidate(2);
    review.avatar_unavailable.store(false, Ordering::SeqCst);
    review.avatar_removed.store(true, Ordering::SeqCst);
    let (waiting, resume) = delay_fixture_request(&delays, format!("/api/workspace/v1/users/{A}"));
    let mut current = tokio::spawn(load(
        profile.clone(),
        session.owner.clone(),
        session.generation,
    ));
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(
        timeout(Duration::from_millis(50), &mut current)
            .await
            .is_err()
    );
    resume.send(()).unwrap();
    assert_eq!(current.await.unwrap().unwrap(), None);
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Автоотметка не отправляет POST для письма, ушедшего из исходной папки.
#[tokio::test]
async fn opening_mail_marks_read_in_the_confirmed_folder_only() {
    use crate::sections::SectionWriteError;

    let (origin, server, writes) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let session = sign_in(&profile, &origin, "bob", None).await;
    let outgoing = profile
        .load_mail_outgoing_mailboxes(session.owner.clone(), session.generation)
        .await
        .unwrap();
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].mailbox_id, MAILBOX);
    assert_eq!(outgoing[0].address.as_deref(), Some("member@example.test"));
    assert_eq!(
        profile
            .mark_mail_read(
                session.owner.clone(),
                session.generation,
                DRAFTS.into(),
                MESSAGE.into()
            )
            .await,
        Err(SectionWriteError::Conflict)
    );
    assert!(writes.lock().unwrap().is_empty());
    profile
        .mark_mail_read(
            session.owner,
            session.generation,
            FOLDER.into(),
            MESSAGE.into(),
        )
        .await
        .unwrap();
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        [("POST".into(), B.into())]
    );
    profile.shutdown().await.unwrap();
    server.abort();
}
