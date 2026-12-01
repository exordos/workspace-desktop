//! Проверяет команды почтовых подключений через штатный HTTPS-клиент.
//! Покрывает добавление, переподключение, подтверждение и смену входа.

use super::*;

use workspace_core::mail::{ConnectMailbox, MailboxEndpoint, MailboxTls};

const NEW_BOX: Uuid = Uuid::from_u128(51);
const EMAIL: &str = "new@example.org";
const LOGIN: &str = "mail-login";
const PASSWORD: &str = "loopback-password-only";

/// Собирает ручные параметры подключения с обоими вариантами TLS.
fn connection(username: Option<&str>) -> ConnectMailbox {
    ConnectMailbox {
        id: NEW_BOX,
        email: EMAIL.into(),
        username: username.map(str::to_owned),
        password: PASSWORD.into(),
        imap: MailboxEndpoint {
            host: "imap.example.org".into(),
            port: 993,
            tls: MailboxTls::Implicit,
        },
        smtp: MailboxEndpoint {
            host: "smtp.example.org".into(),
            port: 587,
            tls: MailboxTls::StartTls,
        },
    }
}

/// Строит ответ бэкенда с публичными настройками и текущим состоянием ящика.
fn mailbox(disabled: bool, username: &str) -> Value {
    json!({
        "uuid": NEW_BOX,
        "project_id": "project",
        "provider": "imap_smtp",
        "capabilities": ["mail"],
        "disabled": disabled,
        "status": "new",
        "settings": {
            "email": EMAIL,
            "username": username,
            "imap": {"host": "imap.example.org", "port": 993, "tls": "implicit"},
            "smtp": {"host": "smtp.example.org", "port": 587, "tls": "starttls"}
        }
    })
}

/// Строит ожидаемое тело POST, опуская логин для входа по адресу.
fn post_body(username: Option<&str>) -> Value {
    let mut settings = mailbox(false, username.unwrap_or(EMAIL))["settings"].clone();
    settings["password"] = json!(PASSWORD);
    if username.is_none() {
        settings.as_object_mut().unwrap().remove("username");
    }
    json!({"uuid": NEW_BOX, "provider": "imap_smtp", "settings": settings})
}

/// Возвращает ожидаемый PUT для переподключения или отключения ящика.
fn put(path: &str, body: Value, response: Value) -> Step {
    Step {
        method: "PUT",
        payload: Some(body),
        ..Step::get(A, path, response)
    }
}

/// Создание и повтор по прежнему UUID возвращают один ящик и игнорируют поле пароля в ответе.
#[tokio::test]
async fn connects_mailbox_and_confirmed_retry_sends_no_second_post() {
    let path = format!("external_accounts/{NEW_BOX}");
    let mut response = mailbox(false, EMAIL);
    response["settings"]["password"] = json!(PASSWORD);
    let server = Server::start(vec![
        Step::get(A, &path, Value::Null).status(404),
        Step::post(
            A,
            "external_accounts/",
            Some(post_body(None)),
            response.clone(),
        )
        .status(201),
        Step::get(A, &path, response.clone()),
        Step::get(A, &path, response),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let request = connection(None);
    let created = client
        .connect_mailbox(&owner, generation, &request)
        .await
        .unwrap();
    assert_eq!(created.id, NEW_BOX);
    assert_eq!(created.address.as_deref(), Some(EMAIL));
    assert_eq!(created.status, MailboxStatus::New);
    assert!(!format!("{created:?}").contains(PASSWORD));
    assert!(!format!("{:?}", request.connection()).contains(PASSWORD));
    assert_eq!(
        client.connect_mailbox(&owner, generation, &request).await,
        Ok(created.clone())
    );
    assert_eq!(
        client.get_mailbox(&owner, generation, NEW_BOX).await,
        Ok(created)
    );
    server.verify().await;
}

/// После неопределённого POST статус можно проверить отдельным GET без пароля и повтора записи.
#[tokio::test]
async fn lost_create_response_can_be_checked_without_password() {
    let path = format!("external_accounts/{NEW_BOX}");
    let server = Server::start(vec![
        Step::get(A, &path, Value::Null).status(404),
        Step::post(
            A,
            "external_accounts/",
            Some(post_body(Some(LOGIN))),
            Value::Null,
        )
        .lost(),
        Step::get(A, &path, Value::Null).status(404),
        Step::get(A, &path, mailbox(false, LOGIN)),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let mut request = connection(Some(LOGIN));
    assert_eq!(
        client.connect_mailbox(&owner, generation, &request).await,
        Err(MailError::UnknownWrite)
    );
    request.password.clear();
    assert_eq!(
        client
            .confirm_mailbox_connection(&owner, generation, request.connection())
            .await
            .unwrap()
            .id,
        NEW_BOX
    );
    server.verify().await;
}

/// Отличает запрет, конфликт настроек и чужую карточку от разрешённого повтора.
#[tokio::test]
async fn rejects_forbidden_write_and_unrelated_mailbox_confirmation() {
    let path = format!("external_accounts/{NEW_BOX}");
    let mut conflict = mailbox(false, LOGIN);
    conflict["settings"]["smtp"]["tls"] = json!("implicit");
    let mut wrong_owner = mailbox(false, LOGIN);
    wrong_owner["owner_user_uuid"] = json!(B);
    let mut wrong_id = mailbox(false, LOGIN);
    wrong_id["uuid"] = json!(ACCOUNT);
    let mut wrong_project = mailbox(false, LOGIN);
    wrong_project["project_id"] = json!("another-project");
    let server = Server::start(vec![
        Step::get(A, &path, Value::Null).status(404),
        Step::post(
            A,
            "external_accounts/",
            Some(post_body(Some(LOGIN))),
            json!({"error": PASSWORD}),
        )
        .status(403),
        Step::get(A, &path, conflict),
        Step::get(A, &path, wrong_owner),
        Step::get(A, &path, wrong_id),
        Step::get(A, &path, wrong_project),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let request = connection(Some(LOGIN));
    for expected in [
        MailError::Forbidden,
        MailError::Conflict,
        MailError::InvalidResponse,
        MailError::InvalidResponse,
        MailError::InvalidResponse,
    ] {
        let error = client
            .connect_mailbox(&owner, generation, &request)
            .await
            .unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains(PASSWORD));
    }
    server.verify().await;
}

/// Отключает ящик, подтверждает флаг после обрыва и обновляет пароль при переподключении.
#[tokio::test]
async fn disables_and_reconnects_without_guessing_an_unconfirmed_password_change() {
    let path = format!("external_accounts/{NEW_BOX}");
    let enabled = mailbox(false, LOGIN);
    let disabled = mailbox(true, LOGIN);
    let enable = json!({"disabled": false, "settings": {"password": PASSWORD}});
    let server = Server::start(vec![
        Step::get(A, &path, enabled.clone()),
        put(&path, json!({"disabled": true}), disabled.clone()).lost(),
        Step::get(A, &path, disabled.clone()),
        Step::get(A, &path, disabled.clone()),
        Step::get(A, &path, disabled),
        put(&path, enable.clone(), enabled.clone()),
        Step::get(A, &path, enabled),
        put(&path, enable, Value::Null).lost(),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for _ in 0..2 {
        assert!(
            client
                .disable_mailbox(&owner, generation, NEW_BOX)
                .await
                .unwrap()
                .disabled
        );
    }
    assert!(
        !client
            .update_mailbox_password(&owner, generation, NEW_BOX, PASSWORD)
            .await
            .unwrap()
            .disabled
    );
    assert_eq!(
        client
            .update_mailbox_password(&owner, generation, NEW_BOX, PASSWORD)
            .await,
        Err(MailError::UnknownWrite)
    );
    server.verify().await;
}

/// Не отправляет новый пароль ресурсу, который принадлежит другому провайдеру.
#[tokio::test]
async fn refuses_to_send_password_to_a_non_mail_provider() {
    let path = format!("external_accounts/{NEW_BOX}");
    let row = json!({"uuid": NEW_BOX, "project_id": "project", "provider": "zulip", "status": "active", "disabled": false, "capabilities": ["messenger"]});
    let server = Server::start(vec![Step::get(A, path, row)]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .update_mailbox_password(&owner, generation, NEW_BOX, PASSWORD)
            .await,
        Err(MailError::NotFound)
    );
    server.verify().await;
}

/// Отбрасывает запоздалый результат создания и блокирует параллельную запись по его UUID.
#[tokio::test]
async fn creation_is_serialized_and_discards_late_confirmation_after_relogin() {
    let path = format!("external_accounts/{NEW_BOX}");
    let (accepted, ready) = oneshot::channel();
    let (resume, delayed) = oneshot::channel();
    let row = mailbox(false, LOGIN);
    let mut post = Step::post(
        A,
        "external_accounts/",
        Some(post_body(Some(LOGIN))),
        row.clone(),
    )
    .status(201);
    post.pause = Some((accepted, delayed));
    let server = Server::start(vec![
        Step::get(A, &path, Value::Null).status(404),
        post,
        Step::get(A, &path, row),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let pending = {
        let client = client.clone();
        let owner = owner.clone();
        tokio::spawn(async move {
            client
                .connect_mailbox(&owner, generation, &connection(Some(LOGIN)))
                .await
        })
    };
    timeout(TIMEOUT, ready).await.unwrap().unwrap();
    assert_eq!(
        client
            .connect_mailbox(&owner, generation, &connection(Some(LOGIN)))
            .await,
        Err(MailError::Busy)
    );
    fixture.auth.logout_generation(&owner, generation).unwrap();
    let (owner, next_generation) = server.login(&fixture, A);
    resume.send(()).unwrap();
    assert_eq!(
        timeout(TIMEOUT, pending).await.unwrap().unwrap(),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    let request = connection(Some(LOGIN));
    assert_eq!(
        client
            .confirm_mailbox_connection(&owner, next_generation, request.connection())
            .await
            .unwrap()
            .id,
        NEW_BOX
    );
    server.verify().await;
}
