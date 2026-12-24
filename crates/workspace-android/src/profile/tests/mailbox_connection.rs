//! Проверяет Android-команды подключения и сверки на локальном HTTPS с двумя входами.

use super::*;
use crate::{
    mail::mailbox_connection::{
        MailConnectionAttempt, MailConnectionEndpoint, MailConnectionTls, MailboxConnectionStatus,
    },
    sections::SectionWriteError,
};

const PATH: &str = "/api/workspace/v1/external_accounts/";
const FIRST: &str = "00000000-0000-0000-0000-000000000081";
const OTHER: &str = "00000000-0000-0000-0000-000000000082";
const PENDING: &str = "00000000-0000-0000-0000-000000000083";
const EMAIL: &str = "fixture@example.test";
const SECRET: &str = "test-fixture-secret";

/// Разводит результаты по UUID, владельцу и состоянию ответа, сохраняя только журнал идентификаторов.
#[derive(Default)]
pub(super) struct Fixture {
    writes: Mutex<Vec<String>>, // UUID команд A, которые принял локальный сервер.
    reveal_pending: AtomicBool, // Запись стала видна после сбоя POST и первоначальной сверки.
}

impl Fixture {
    /// Отвечает на почтовые запросы A или B без обращения к почтовым серверам.
    pub(super) fn respond(
        &self,
        method: &str,
        path: &str,
        user: &str,
        payload: &Value,
    ) -> Option<(&'static str, Value)> {
        let id = path.strip_prefix(PATH)?;
        let writes = self.writes.lock().unwrap();
        let created = |id: &str| writes.iter().any(|posted| posted == id);
        let pending_visible = created(PENDING) && self.reveal_pending.load(Ordering::SeqCst);
        if user == B && method == "GET" {
            return Some(if id.is_empty() {
                ("200 OK", json!([]))
            } else {
                ("404 Not Found", Value::Null)
            });
        }
        if user != A {
            return Some(("403 Forbidden", Value::Null));
        }
        Some(match (method, id) {
            ("GET", "") => {
                let mut rows = Vec::new();
                if created(FIRST) {
                    rows.push(row(FIRST, EMAIL, "syncing"));
                }
                if pending_visible {
                    rows.push(row(PENDING, EMAIL, "active"));
                }
                ("200 OK", json!(rows))
            }
            ("GET", OTHER) => ("200 OK", row(OTHER, "other@example.test", "active")),
            ("GET", FIRST) if created(FIRST) => ("200 OK", row(FIRST, EMAIL, "syncing")),
            ("GET", PENDING) if pending_visible => ("200 OK", row(PENDING, EMAIL, "active")),
            ("GET", _) => ("404 Not Found", Value::Null),
            ("POST", "") => {
                let posted = payload["uuid"].as_str().unwrap();
                assert!(matches!(posted, FIRST | PENDING));
                assert_eq!(
                    payload,
                    &json!({
                        "uuid": posted,
                        "provider": "imap_smtp",
                        "settings": {
                            "email": EMAIL, "username": "fixture",
                            "password": SECRET,
                            "imap": {"host":"imap.example.test","port":993,"tls":"implicit"},
                            "smtp": {"host":"smtp.example.test","port":587,"tls":"starttls"}
                        }
                    })
                );
                drop(writes);
                self.writes.lock().unwrap().push(posted.into());
                if posted == PENDING {
                    ("503 Service Unavailable", Value::Null)
                } else {
                    ("201 Created", row(FIRST, EMAIL, "syncing"))
                }
            }
            _ => return None,
        })
    }
}

/// Возвращает карточку с несекретными настройками реального формата Core.
fn row(id: &str, email: &str, status: &str) -> Value {
    json!({
        "uuid":id, "project_id":PROJECT, "owner_user_uuid":A,
        "provider":"imap_smtp", "status":status, "disabled":false, "capabilities":["mail"],
        "settings":{
            "email":email, "username":"fixture",
            "imap":{"host":"imap.example.test","port":993,"tls":"implicit"},
            "smtp":{"host":"smtp.example.test","port":587,"tls":"starttls"}
        }
    })
}

/// Готовит одну Android-команду создания или проверки указанной попытки.
fn attempt(id: &str) -> MailConnectionAttempt {
    MailConnectionAttempt {
        id: id.into(),
        email: EMAIL.into(),
        username: Some("fixture".into()),
        imap: MailConnectionEndpoint {
            host: "imap.example.test".into(),
            port: 993,
            tls: MailConnectionTls::Implicit,
        },
        smtp: MailConnectionEndpoint {
            host: "smtp.example.test".into(),
            port: 587,
            tls: MailConnectionTls::StartTls,
        },
    }
}

/// Проверяет результат, конфликт, сверку с тем же UUID, каталог и изоляцию A/B.
#[tokio::test]
async fn mailbox_connection_confirms_original_attempt_without_password_and_isolates_accounts() {
    let remote = Arc::new(FixtureReviewState {
        mailbox: Some(Fixture::default()),
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let b = sign_in(&profile, &origin, "bob", None).await;
    let connect = |id| {
        profile.connect_mail_mailbox(a.owner.clone(), a.generation, attempt(id), SECRET.into())
    };
    let confirm =
        |id| profile.confirm_mail_mailbox_connection(a.owner.clone(), a.generation, attempt(id));

    let created = connect(FIRST).await.unwrap();
    assert_eq!(created.mailbox_id, FIRST);
    assert_eq!(created.address.as_deref(), Some(EMAIL));
    assert_eq!(created.status, MailboxConnectionStatus::Syncing);
    assert_eq!(confirm(FIRST).await.unwrap(), created);
    assert_eq!(connect(OTHER).await, Err(SectionWriteError::Conflict));
    assert_eq!(confirm(OTHER).await, Err(SectionWriteError::Conflict));
    assert_eq!(
        connect(PENDING).await,
        Err(SectionWriteError::UnknownOutcome)
    );
    assert_eq!(confirm(PENDING).await, Err(SectionWriteError::NotFound));

    let fixture = remote.mailbox.as_ref().unwrap();
    fixture.reveal_pending.store(true, Ordering::SeqCst);
    let confirmed = confirm(PENDING).await.unwrap();
    assert_eq!(confirmed.mailbox_id, PENDING);
    assert_eq!(confirmed.status, MailboxConnectionStatus::Active);
    assert_eq!(connect(PENDING).await.unwrap(), confirmed);
    assert_eq!(*fixture.writes.lock().unwrap(), [FIRST, PENDING]);
    assert_eq!(
        profile
            .load_mail_mailboxes(a.owner.clone(), a.generation)
            .await
            .unwrap(),
        [created, confirmed]
    );
    assert!(
        profile
            .load_mail_mailboxes(b.owner.clone(), b.generation)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        profile
            .confirm_mail_mailbox_connection(b.owner, b.generation, attempt(PENDING))
            .await,
        Err(SectionWriteError::NotFound)
    );
    profile.logout(a.owner.clone(), a.generation).await.unwrap();
    assert_eq!(confirm(PENDING).await, Err(SectionWriteError::StaleSession));
    profile.shutdown().await.unwrap();
    server.abort();
}
