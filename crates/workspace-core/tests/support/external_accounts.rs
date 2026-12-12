//! Проверяет штатное обновление Zulip через локальный HTTPS.
//! Сверяет точный UUID, полное тело запроса, чтение статуса и поздний ответ после выхода.

use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use tokio::{sync::oneshot, time::timeout};
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    messenger::{
        MessengerSource,
        external_accounts::{ExternalAccountStatus, ZulipCredentials, ZulipUpdateError},
    },
};

use super::{
    Fixture,
    mail::{CA, Server, Step},
};

const USER: &str = "zulip-owner";
const OTHER: &str = "other-owner";
const ID: Uuid = Uuid::from_u128(12);
const LIST: &str =
    "messenger/external_accounts/?provider=zulip&page_limit=50&sort_key=uuid&sort_dir=asc";
const URL: &str = "https://zulip.example/team";
const EMAIL: &str = "person@example.org";
const TEST_KEY: &str = "synthetic-credential";

/// Возвращает публичный объект Workspace, включая скрываемые Core лишние поля.
fn row(status: &str) -> Value {
    json!({
        "uuid": ID,
        "provider": "zulip",
        "project_id": "project",
        "status": status,
        "disabled": false,
        "settings": {"server_url": URL, "email": EMAIL, "api_key": "ignored-wire-field"},
        "error_description": "ignored-wire-error",
    })
}

/// Ожидает PUT только выбранного UUID и только трёх новых настроек Zulip.
fn put(response: Value) -> Step {
    Step::put(
        USER,
        format!("messenger/external_accounts/{ID}"),
        json!({"settings": {"server_url": URL, "email": EMAIL, "api_key": TEST_KEY}}),
        response,
    )
}

/// Воспроизводит ввод адреса API и пробелов по краям каждого поля.
fn credentials() -> ZulipCredentials {
    ZulipCredentials::new(
        "  https://zulip.example/team/api/v1/  ",
        " person@example.org ",
        " synthetic-credential ",
    )
    .unwrap()
}

/// Проверяет обновление, разные отказы, неопределённый ответ и отзыв поколения.
#[tokio::test]
async fn external_accounts_updates_selected_zulip_and_checks_owner_and_generation() {
    let path = format!("messenger/external_accounts/{ID}");
    let (reading, wait_for_get) = oneshot::channel();
    let (reply_with_status, wait_before_status) = oneshot::channel();
    let (arrived, wait_for_put) = oneshot::channel();
    let (resume, wait_before_reply) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        put(row("new")),
        Step::get(USER, &path, row("syncing")).pause(reading, wait_before_status),
        put(json!({})).status(403),
        put(json!({})).status(404),
        put(json!({})).lost(),
        put(json!("не подтверждение записи")),
        put(row("new")),
        Step::get(USER, &path, json!({})).status(403),
        put(row("new")).pause(arrived, wait_before_reply),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    let source = MessengerSource::with_private_ca(ca.as_ref()).unwrap();
    let accounts = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap()
        .accounts;
    let account = &accounts[0];
    assert_eq!(account.id, ID);
    assert_eq!(account.server_url(), Some(URL));
    assert_eq!(account.email(), Some(EMAIL));
    assert_eq!(account.origin.as_deref(), Some("https://zulip.example"));
    let debug = format!("{account:?}");
    assert!(!debug.contains("ignored-wire"));
    assert!(!debug.contains(EMAIL));

    let (other, other_generation) = server.login(&fixture, OTHER);
    assert!(matches!(
        source
            .update_zulip_credentials(
                &fixture.auth,
                &other,
                other_generation,
                account,
                credentials(),
            )
            .await,
        Err(ZulipUpdateError::Auth(AuthError::SessionUnavailable))
    ));
    let mut wrong_uuid = account.clone();
    wrong_uuid.id = Uuid::from_u128(13);
    assert!(matches!(
        source
            .update_zulip_credentials(
                &fixture.auth,
                &owner,
                generation,
                &wrong_uuid,
                credentials()
            )
            .await,
        Err(ZulipUpdateError::NotFound)
    ));

    let update = || {
        source.update_zulip_credentials(&fixture.auth, &owner, generation, account, credentials())
    };
    let duplicate = async {
        timeout(std::time::Duration::from_secs(5), wait_for_get)
            .await
            .expect("сервер не получил GET статуса")
            .unwrap();
        let result = timeout(std::time::Duration::from_secs(5), update()).await;
        reply_with_status.send(()).unwrap();
        assert!(matches!(result, Ok(Err(ZulipUpdateError::AlreadyUpdating))));
    };
    let (updated, ()) = tokio::join!(update(), duplicate);
    let updated = updated.unwrap();
    assert_eq!(updated.status, ExternalAccountStatus::Syncing);
    assert!(matches!(update().await, Err(ZulipUpdateError::Forbidden)));
    assert!(matches!(update().await, Err(ZulipUpdateError::NotFound)));
    assert!(matches!(
        update().await,
        Err(ZulipUpdateError::OutcomeUnknown)
    ));
    assert!(matches!(
        update().await,
        Err(ZulipUpdateError::OutcomeUnknown)
    ));
    assert!(matches!(
        update().await,
        Err(ZulipUpdateError::StatusUnavailable)
    ));

    let logout = async {
        timeout(std::time::Duration::from_secs(5), wait_for_put)
            .await
            .expect("сервер не получил PUT перед выходом")
            .unwrap();
        fixture.auth.logout(&owner.account_id).unwrap();
        resume.send(()).unwrap();
    };
    let (old, ()) = tokio::join!(update(), logout);
    assert!(matches!(
        old,
        Err(ZulipUpdateError::Auth(AuthError::SessionUnavailable))
    ));
    assert!(matches!(
        update().await,
        Err(ZulipUpdateError::Auth(AuthError::SessionUnavailable))
    ));
    server.verify().await;
}
