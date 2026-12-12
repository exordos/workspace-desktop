//! Проверяет обновление и отвязку Zulip через локальный HTTPS.
//! Сверяет UUID, тело запроса, чтение после операции и поздний ответ после выхода.

use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use tokio::{sync::oneshot, time::timeout};
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    messenger::{
        MessengerSource,
        external_accounts::{
            ExternalAccountStatus, ZulipCredentials, ZulipUnlinkError, ZulipUnlinkOutcome,
            ZulipUpdateError,
        },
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

/// Создаёт источник мессенджера, который доверяет сертификату локального HTTPS.
fn source() -> MessengerSource {
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    MessengerSource::with_private_ca(ca.as_ref()).unwrap()
}

/// Проверяет ожидание DELETE, общий запрет с PUT и чтение актуального списка после успеха.
#[tokio::test]
async fn external_accounts_unlink_sends_one_bodyless_delete_and_can_refresh() {
    let path = format!("messenger/external_accounts/{ID}");
    let (arrived, wait_for_delete) = oneshot::channel();
    let (resume, wait_before_reply) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 204).pause(arrived, wait_before_reply),
        Step::get(USER, LIST, json!([])).page_limit(50),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let source = source();
    let accounts = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap()
        .accounts;
    let account = &accounts[0];
    let unlink = || source.unlink_zulip_account(&fixture.auth, &owner, generation, account);

    let mut invalid = account.clone();
    invalid.id = Uuid::from_u128(13);
    assert!(matches!(
        source
            .unlink_zulip_account(&fixture.auth, &owner, generation, &invalid)
            .await,
        Err(ZulipUnlinkError::NotFound)
    ));
    let mut invalid = account.clone();
    invalid.provider = "other".to_owned();
    assert!(matches!(
        source
            .unlink_zulip_account(&fixture.auth, &owner, generation, &invalid)
            .await,
        Err(ZulipUnlinkError::NotFound)
    ));

    let while_pending = async {
        timeout(std::time::Duration::from_secs(5), wait_for_delete)
            .await
            .expect("сервер не получил DELETE")
            .unwrap();
        let duplicate = timeout(std::time::Duration::from_secs(5), unlink()).await;
        let update = timeout(
            std::time::Duration::from_secs(5),
            source.update_zulip_credentials(
                &fixture.auth,
                &owner,
                generation,
                account,
                credentials(),
            ),
        )
        .await;
        resume.send(()).unwrap();
        assert!(matches!(
            duplicate,
            Ok(Err(ZulipUnlinkError::AlreadyUpdating))
        ));
        assert!(matches!(update, Ok(Err(ZulipUpdateError::AlreadyUpdating))));
    };
    let (unlinked, ()) = tokio::join!(unlink(), while_pending);
    assert!(matches!(unlinked, Ok(ZulipUnlinkOutcome::Unlinked)));

    let refreshed = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap();
    assert!(refreshed.accounts.is_empty());
    assert!(matches!(unlink().await, Ok(ZulipUnlinkOutcome::Unlinked)));
    server.verify().await;
}

/// Проверяет, что при отказе запись остаётся и следующий DELETE требует отдельного вызова.
#[tokio::test]
async fn external_accounts_unlink_forbidden_preserves_account_for_explicit_retry() {
    let path = format!("messenger/external_accounts/{ID}");
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 401),
        Step::delete(USER, &path, 403),
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 200),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let source = source();
    let accounts = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap()
        .accounts;
    let unlink = || source.unlink_zulip_account(&fixture.auth, &owner, generation, &accounts[0]);
    assert!(matches!(unlink().await, Err(ZulipUnlinkError::Forbidden)));
    assert!(matches!(unlink().await, Err(ZulipUnlinkError::Forbidden)));
    let refreshed = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap();
    assert_eq!(refreshed.accounts, accounts);
    assert!(matches!(unlink().await, Ok(ZulipUnlinkOutcome::Unlinked)));
    server.verify().await;
}

/// Проверяет повтор чтения после потери ответа и после ошибки на второй странице списка.
#[tokio::test]
async fn external_accounts_unlink_requires_authoritative_read_before_retry() {
    let path = format!("messenger/external_accounts/{ID}");
    let marker = Uuid::from_u128(11);
    let next_page = format!("{LIST}&page_marker={marker}");
    let last = Uuid::from_u128(62);
    let next_full_page = format!("{LIST}&page_marker={last}");
    let full_page: Vec<_> = (13..=62)
        .map(|uuid| {
            let mut item = row("active");
            item["uuid"] = json!(Uuid::from_u128(uuid));
            item
        })
        .collect();
    let mut first_row = row("active");
    first_row["uuid"] = json!(marker);
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 503),
        Step::get(USER, LIST, json!([])).status(403),
        Step::get(USER, LIST, json!([first_row.clone()]))
            .marker(marker)
            .page_limit(1),
        Step::get(USER, &next_page, json!([])).status(500),
        Step::get(USER, LIST, json!([first_row]))
            .marker(marker)
            .page_limit(1),
        Step::get(USER, &next_page, json!([row("active")])),
        Step::delete(USER, &path, 204).lost(),
        Step::get(USER, LIST, json!([])).status(404),
        Step::get(USER, LIST, json!([])),
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 404),
        Step::get(USER, LIST, json!(full_page)).page_limit(50),
        Step::get(USER, &next_full_page, json!([])).page_limit(50),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let source = source();
    let accounts = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap()
        .accounts;
    let unlink = || source.unlink_zulip_account(&fixture.auth, &owner, generation, &accounts[0]);
    assert!(matches!(
        unlink().await,
        Err(ZulipUnlinkError::OutcomeUnknown)
    ));
    assert!(matches!(
        unlink().await,
        Err(ZulipUnlinkError::OutcomeUnknown)
    ));
    assert!(matches!(
        unlink().await,
        Ok(ZulipUnlinkOutcome::StillLinked)
    ));
    assert!(matches!(
        unlink().await,
        Err(ZulipUnlinkError::OutcomeUnknown)
    ));
    assert!(matches!(
        source
            .reconcile_zulip_unlink(&fixture.auth, &owner, generation, &accounts[0])
            .await,
        Err(ZulipUnlinkError::OutcomeUnknown)
    ));
    assert!(matches!(
        source
            .reconcile_zulip_unlink(&fixture.auth, &owner, generation, &accounts[0])
            .await,
        Ok(ZulipUnlinkOutcome::StillLinked)
    ));
    assert!(matches!(unlink().await, Ok(ZulipUnlinkOutcome::Unlinked)));
    server.verify().await;
}

/// Проверяет, что ответ старого входа не переносится в другой профиль, а новый вход сверяет состояние.
#[tokio::test]
async fn external_accounts_unlink_reconciles_after_switching_from_a_to_b_and_back() {
    let path = format!("messenger/external_accounts/{ID}");
    let (arrived, wait_for_delete) = oneshot::channel();
    let (resume, wait_before_reply) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        Step::delete(USER, &path, 204).pause(arrived, wait_before_reply),
        Step::get(USER, LIST, json!([row("active")])),
        Step::get(USER, LIST, json!([])).page_limit(50),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let source = source();
    let accounts = source
        .external_accounts_page(&fixture.auth, &owner, generation, None)
        .await
        .unwrap()
        .accounts;
    let account = &accounts[0];
    let switch = async {
        timeout(std::time::Duration::from_secs(5), wait_for_delete)
            .await
            .expect("сервер не получил DELETE перед переключением")
            .unwrap();
        fixture.auth.logout(&owner.account_id).unwrap();
        let other = server.login(&fixture, OTHER);
        let fresh = server.login(&fixture, USER);
        resume.send(()).unwrap();
        (other, fresh)
    };
    let (old, ((other, other_generation), (fresh, fresh_generation))) = tokio::join!(
        source.unlink_zulip_account(&fixture.auth, &owner, generation, account),
        switch
    );
    assert!(matches!(
        old,
        Err(ZulipUnlinkError::Auth(AuthError::SessionUnavailable))
    ));
    assert_ne!(generation, fresh_generation);
    for (profile, current_generation) in [(&other, other_generation), (&fresh, fresh_generation)] {
        assert!(matches!(
            source
                .unlink_zulip_account(&fixture.auth, profile, current_generation, account)
                .await,
            Err(ZulipUnlinkError::Auth(AuthError::SessionUnavailable))
        ));
    }
    let fresh_accounts = source
        .external_accounts_page(&fixture.auth, &fresh, fresh_generation, None)
        .await
        .unwrap()
        .accounts;
    assert!(matches!(
        source
            .unlink_zulip_account(&fixture.auth, &fresh, fresh_generation, &fresh_accounts[0])
            .await,
        Ok(ZulipUnlinkOutcome::Unlinked)
    ));
    server.verify().await;
}

/// Проверяет, что поздний GET скрывает удалённую запись, а новый GET принимает повторную привязку.
#[tokio::test]
async fn external_accounts_unlink_distinguishes_delayed_list_from_relinked_uuid() {
    let path = format!("messenger/external_accounts/{ID}");
    let (arrived, wait_for_list) = oneshot::channel();
    let (resume, wait_before_reply) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(USER, LIST, json!([row("active")])),
        Step::get(USER, LIST, json!([row("active")]))
            .page_limit(50)
            .pause(arrived, wait_before_reply),
        Step::delete(USER, &path, 204),
        Step::get(USER, LIST, json!([row("syncing")])).page_limit(50),
        Step::delete(USER, &path, 204),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, USER);
    let source = source();
    let read = || source.external_accounts_page(&fixture.auth, &owner, generation, None);
    let accounts = read().await.unwrap().accounts;
    let old_account = &accounts[0];
    let unlink_old = || source.unlink_zulip_account(&fixture.auth, &owner, generation, old_account);

    let unlink_after_read_starts = async {
        timeout(std::time::Duration::from_secs(5), wait_for_list)
            .await
            .expect("сервер не получил GET до отвязки")
            .unwrap();
        let result = timeout(std::time::Duration::from_secs(5), unlink_old()).await;
        resume.send(()).unwrap();
        assert!(matches!(result, Ok(Ok(ZulipUnlinkOutcome::Unlinked))));
    };
    let (delayed, ()) = tokio::join!(read(), unlink_after_read_starts);
    assert!(delayed.unwrap().accounts.is_empty());

    let restored = read().await.unwrap().accounts;
    assert_eq!(restored[0].id, ID);
    assert_eq!(restored[0].status, ExternalAccountStatus::Syncing);
    assert!(matches!(
        unlink_old().await,
        Ok(ZulipUnlinkOutcome::Unlinked)
    ));
    assert!(matches!(
        source
            .update_zulip_credentials(
                &fixture.auth,
                &owner,
                generation,
                old_account,
                credentials(),
            )
            .await,
        Err(ZulipUpdateError::NotFound)
    ));
    assert!(matches!(
        source
            .unlink_zulip_account(&fixture.auth, &owner, generation, &restored[0])
            .await,
        Ok(ZulipUnlinkOutcome::Unlinked)
    ));
    server.verify().await;
}
