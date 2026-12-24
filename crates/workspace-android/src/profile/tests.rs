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
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use workspace_core::auth::{IamClient, IamError, IamProject, IamToken};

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

/// Запускает локальное HTTPS и отдаёт разные записи по подтверждённому токену.
async fn serve_sections() -> (String, tokio::task::JoinHandle<()>) {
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
    let worker = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(socket) = tls.accept(socket).await else {
                    return;
                };
                let mut stream = BufReader::new(socket);
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                let mut user = String::new();
                loop {
                    let mut header = String::new();
                    if stream.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.trim().split_once(':')
                        && name.eq_ignore_ascii_case("authorization")
                    {
                        user = value
                            .trim()
                            .strip_prefix("Bearer ")
                            .unwrap_or_default()
                            .into();
                    }
                }
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default();
                let (status, data) = fixture_response(path, &user);
                let body = data.to_string();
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
    (origin, worker)
}

/// Возвращает договорённые ответы разделов для каждого из двух токенов.
fn fixture_response(path: &str, user: &str) -> (&'static str, Value) {
    let label = match user {
        A => "Alice",
        B => "Bob",
        _ => return ("401 Unauthorized", Value::Null),
    };
    let event = || json!({"uuid":EVENT,"calendar_uuid":CALENDAR,"project_id":PROJECT,"payload":{"kind":"event","title":label,"starts_at":"2026-10-14T12:00:00Z","ends_at":"2026-10-14T13:00:00Z"}});
    let message = || json!({"uuid":MESSAGE,"folder_uuid":FOLDER,"external_account_uuid":MAILBOX,"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","from_address":"sender@example.test","to_addresses":[],"cc_addresses":[],"bcc_addresses":[],"subject":label,"read":false,"starred":false,"draft":false,"delivery_status":"received","attachment_urns":[],"payload":{"kind":"multipart","parts":[{"kind":"text","content":label}]}});
    let body = match path {
        path if path == format!("/api/workspace/v1/mail/drafts/{HTML_DRAFT}")
            || path == format!("/api/workspace/v1/mail/drafts/{LOCAL_DRAFT}") =>
        {
            let local = path.ends_with(LOCAL_DRAFT);
            json!({"uuid":if local {LOCAL_DRAFT} else {HTML_DRAFT},"folder_uuid":DRAFTS,"external_account_uuid":(!local).then_some(MAILBOX),"project_id":PROJECT,"created_at":"2026-10-14T12:00:00Z","updated_at":"2026-10-14T12:15:00Z","from_address":"sender@example.test","to_addresses":["recipient@example.test"],"cc_addresses":[],"bcc_addresses":[],"subject":"Format","read":false,"starred":false,"draft":true,"delivery_status":"draft","attachment_urns":["urn:file:fixture"],"payload":{"kind":"multipart","parts":[{"kind":"html","content":"<p>Visible body</p>"}]}})
        }
        "/api/workspace/v1/messenger/streams/" => {
            json!([{"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false}])
        }
        "/api/workspace/v1/messenger/stream_topics/" => {
            json!([{"uuid":TOPIC,"stream_uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user}])
        }
        path if path.ends_with(CHAT) => {
            json!({"uuid":CHAT,"name":label,"project_id":PROJECT,"user_uuid":user,"private":false,"is_archived":false,"encryption":false,"notification_mode":"all_messages"})
        }
        path if path.ends_with(TOPIC) => {
            json!({"uuid":TOPIC,"stream_uuid":CHAT,"project_id":PROJECT,"user_uuid":user,"is_done":false,"notification_mode":"default"})
        }
        "/api/workspace/v1/messenger/messages/" => {
            json!([{"uuid":CHAT_MESSAGE,"stream_uuid":CHAT,"topic_uuid":TOPIC,"project_id":PROJECT,"user_uuid":user,"author_uuid":user,"created_at":"2026-10-14T12:00:00Z","payload":{"kind":"markdown","content":label}}])
        }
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
    let (origin, server) = serve_sections().await;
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
    let (origin, server) = serve_sections().await;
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
