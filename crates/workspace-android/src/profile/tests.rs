//! Проверяет команды Android-профиля с двумя входами и общими клиентами на локальном HTTPS.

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
use std::{collections::HashMap, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use workspace_core::{
    auth::{IamClient, IamError, IamProject, IamToken},
    messenger::SOURCE_ID,
    storage::Cursor,
    sync::Event,
};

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
const FROM: &str = "2026-10-14T00:00:00Z";
const TO: &str = "2026-10-15T00:00:00Z";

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
    let accounts = Arc::new(JsonAccountStore::open(directory).unwrap());
    let auth = Auth::new(
        Arc::new(TestIam),
        accounts,
        Arc::new(AndroidSecrets(secrets)),
    );
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    WorkspaceProfile::new(
        auth.clone(),
        Arc::new(Storage::open(directory.join("messenger.sqlite3")).unwrap()),
        Arc::new(MessengerSource::with_private_ca(ca.as_ref()).unwrap()),
        MailClient::with_private_ca(auth.clone(), ca.as_ref()).unwrap(),
        CalendarClient::with_private_ca(auth, ca.as_ref()).unwrap(),
    )
    .unwrap()
}

/// Методы записи и локальные тестовые пользователи, принятые HTTPS-фикстурой.
type FixtureWrites = Arc<Mutex<Vec<(String, String)>>>;

/// Запускает локальное HTTPS и отдаёт разные записи по подтверждённому токену.
async fn serve_sections() -> (String, tokio::task::JoinHandle<()>, FixtureWrites) {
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
    let worker = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let tls = tls.clone();
            let capture = capture.clone();
            tokio::spawn(async move {
                let Ok(socket) = tls.accept(socket).await else {
                    return;
                };
                let mut stream = BufReader::new(socket);
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                let mut user = String::new();
                let mut length = 0;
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
                } else {
                    serde_json::from_slice(&bytes).unwrap()
                };
                if method == "GET" && path.starts_with("/api/workspace/v1/messenger/files/") {
                    capture
                        .lock()
                        .unwrap()
                        .push(("avatar".into(), user.clone()));
                    let file = if user == A { AVATAR_A } else { AVATAR_B };
                    let body: &[u8] = if path.ends_with(&format!("/{file}/actions/download")) {
                        if user == A {
                            b"GIF89aAlice"
                        } else {
                            b"GIF89aBob"
                        }
                    } else {
                        b""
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
                let (status, data) = fixture_response(method, path, query, &user, payload);
                let body = if status.starts_with("204") {
                    String::new()
                } else {
                    data.to_string()
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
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
) -> (&'static str, Value) {
    let label = match user {
        A => "Alice",
        B => "Bob",
        _ => return ("401 Unauthorized", Value::Null),
    };
    let event = || json!({"uuid":EVENT,"calendar_uuid":CALENDAR,"project_id":PROJECT,"payload":{"kind":"event","title":label,"starts_at":"2026-10-14T12:00:00Z","ends_at":"2026-10-14T13:00:00Z"}});
    let message = || json!({"uuid":MESSAGE,"folder_uuid":FOLDER,"external_account_uuid":MAILBOX,"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","from_address":"sender@example.test","to_addresses":[],"cc_addresses":[],"bcc_addresses":[],"subject":label,"read":false,"starred":false,"draft":false,"delivery_status":"received","attachment_urns":[],"payload":{"kind":"multipart","parts":[{"kind":"text","content":label}]}});
    let chat_message = |id, author, text: &str, time| json!({"uuid":id,"stream_uuid":CHAT,"topic_uuid":TOPIC,"project_id":PROJECT,"user_uuid":user,"author_uuid":author,"created_at":time,"payload":{"kind":"markdown","content":text}});
    let own_message = || chat_message(CHAT_MESSAGE, user, label, "2026-10-14T12:00:00Z");
    let foreign_message =
        || chat_message(FOREIGN_CHAT_MESSAGE, A, "Shared", "2026-10-14T12:00:01Z");
    let body = match path {
        path if path == format!("/api/workspace/v1/mail/drafts/{HTML_DRAFT}")
            || path == format!("/api/workspace/v1/mail/drafts/{LOCAL_DRAFT}") =>
        {
            let local = path.ends_with(LOCAL_DRAFT);
            json!({"uuid":if local {LOCAL_DRAFT} else {HTML_DRAFT},"folder_uuid":DRAFTS,"external_account_uuid":(!local).then_some(MAILBOX),"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","updated_at":"2026-10-14T12:15:00Z","from_address":"sender@example.test","to_addresses":["recipient@example.test"],"cc_addresses":[],"bcc_addresses":[],"subject":"Format","read":false,"starred":false,"draft":true,"delivery_status":"draft","attachment_urns":["urn:file:fixture"],"payload":{"kind":"multipart","parts":[{"kind":"html","content":"<p>Visible body</p>"}]}})
        }
        "/api/workspace/v1/messenger/streams/" => {
            let avatar = format!("urn:image:{}", if user == A { AVATAR_A } else { AVATAR_B });
            json!([{"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"avatar":avatar},{"uuid":ALT_CHAT,"name":"Spare","project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false}])
        }
        "/api/workspace/v1/messenger/stream_topics/" => {
            json!([{"uuid":TOPIC,"stream_uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user},{"uuid":ALT_TOPIC,"stream_uuid":ALT_CHAT,"name":"Spare topic","project_id":PROJECT,"user_uuid":user}])
        }
        path if path.ends_with(CHAT) => {
            json!({"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":false,"notification_mode":"all_messages"})
        }
        path if path.ends_with(TOPIC) => {
            json!({"uuid":TOPIC,"stream_uuid":CHAT,"project_id":PROJECT,"user_uuid":user,"is_done":false,"notification_mode":"default"})
        }
        path if path.ends_with(ALT_CHAT) => {
            json!({"uuid":ALT_CHAT,"name":"Второй канал","project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":false,"notification_mode":"all_messages"})
        }
        path if path.ends_with(ALT_TOPIC) => {
            json!({"uuid":ALT_TOPIC,"stream_uuid":ALT_CHAT,"project_id":PROJECT,"user_uuid":user,"is_done":false,"notification_mode":"default"})
        }
        "/api/workspace/v1/messenger/messages/"
            if query.contains(&format!("stream_uuid={ALT_CHAT}")) =>
        {
            json!([])
        }
        "/api/workspace/v1/messenger/messages/" => {
            json!([own_message(), foreign_message()])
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
        path if path.ends_with(user) => {
            json!({"uuid":user,"username":label,"email":"member@example.test","status":"active","status_text":label})
        }
        "/api/workspace/v1/external_accounts/" => {
            json!([{"uuid":MAILBOX,"project_id":PROJECT,"provider":"imap_smtp","settings":{"email":"member@example.test"},"capabilities":["mail"],"disabled":false,"status":"active"}])
        }
        "/api/workspace/v1/mail/folders/" => {
            json!([
                {"uuid":FOLDER,"project_id":PROJECT,"name":label,"kind":"inbox","unread_count":1},
                {"uuid":DRAFTS,"project_id":PROJECT,"external_account_uuid":MAILBOX,"name":"Drafts","kind":"drafts","unread_count":0}
            ])
        }
        "/api/workspace/v1/mail/messages/" => json!([message()]),
        path if path.ends_with(MESSAGE) => message(),
        "/api/workspace/v1/calendar/calendars/" => {
            json!([{"uuid":CALENDAR,"name":label,"primary":true,"read_only":false,"project_id":PROJECT}])
        }
        "/api/workspace/v1/calendar/events/" => json!([event()]),
        path if path.ends_with(EVENT) => event(),
        _ => return ("503 Service Unavailable", Value::Null),
    };
    ("200 OK", body)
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
