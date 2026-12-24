//! Проверяет штатные изменения почты по локальному HTTPS и восстановление результата.

use super::*;

const DESTINATION: Uuid = Uuid::from_u128(40);
const NEW_FOLDER: Uuid = Uuid::from_u128(41);
const CONFLICT_FOLDER: Uuid = Uuid::from_u128(42);
const TRASH: Uuid = Uuid::from_u128(43);

/// Возвращает серверное представление изменяемого письма.
fn state(id: Uuid, folder: Uuid, read: bool, starred: bool) -> Value {
    let mut value = message(
        id,
        None,
        json!([{"kind": "text", "content": "Тело письма"}]),
    );
    value["folder_uuid"] = json!(folder);
    value["read"] = json!(read);
    value["starred"] = json!(starred);
    value
}

/// Отдаёт папку с выбранной связью и счётчиком.
fn folder(id: Uuid, mailbox: Option<Uuid>, name: &str) -> Value {
    json!({
        "uuid": id, "project_id": "project", "external_account_uuid": mailbox,
        "name": name, "kind": "custom", "unread_count": 3
    })
}

/// Проверяет перенос в корзину, восстановление и удаление с безопасной сверкой повторов.
#[tokio::test]
async fn trash_restore_and_delete_use_the_confirmed_source_folder() {
    let path = format!("mail/messages/{NATIVE}");
    let trash_action = format!("{path}/actions/trash/invoke");
    let restore_action = format!("{path}/actions/restore/invoke");
    let local_path = format!("mail/folders/{LOCAL}");
    let trash_path = format!("mail/folders/{TRASH}");
    let destination_path = format!("mail/folders/{DESTINATION}");
    let local = folder(LOCAL, None, "Первоначальная папка");
    let destination = folder(DESTINATION, None, "Восстановленные письма");
    let mut trash = folder(TRASH, None, "Корзина");
    trash["kind"] = json!("trash");
    let before = state(NATIVE, LOCAL, true, false);
    let trashed = state(NATIVE, TRASH, true, false);
    let restored = state(NATIVE, DESTINATION, true, false);
    let server = Server::start(vec![
        Step::get(A, &path, before),
        Step::get(A, &local_path, local),
        Step::post(A, &trash_action, None, trashed.clone()).lost(),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::post(A, &restore_action, None, trashed.clone()).lost(),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::post(A, &restore_action, None, trashed.clone()),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::get(A, &path, trashed.clone()),
        Step::get(A, &trash_path, trash.clone()),
        Step::post(A, &restore_action, None, trashed.clone()),
        Step::get(A, &path, restored.clone()),
        Step::get(A, &destination_path, destination.clone()),
        Step::get(A, &path, restored.clone()),
        Step::get(A, &destination_path, destination.clone()),
        Step::get(A, &path, restored.clone()),
        Step::get(A, &path, restored),
        Step::get(A, &destination_path, destination),
        Step::get(A, &path, trashed),
        Step::get(A, &trash_path, trash),
        Step {
            method: "DELETE",
            ..Step::get(A, &path, Value::Null)
        }
        .status(204)
        .lost(),
        Step::get(A, &path, Value::Null).status(404),
        Step::get(A, &path, Value::Null).status(404),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for _ in 0..2 {
        let mail = client
            .change_message(&owner, generation, NATIVE, MessageAction::Trash(LOCAL))
            .await
            .unwrap();
        assert_eq!(mail.summary.folder_id, TRASH);
    }
    assert_eq!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Restore(TRASH))
            .await,
        Err(MailError::UnknownWrite)
    );
    assert_eq!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Restore(TRASH))
            .await,
        Err(MailError::Validation)
    );
    let mail = client
        .change_message(&owner, generation, NATIVE, MessageAction::Restore(TRASH))
        .await
        .unwrap();
    assert_eq!(mail.summary.folder_id, DESTINATION);
    assert_eq!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Trash(LOCAL))
            .await,
        Err(MailError::Conflict)
    );
    assert_eq!(
        client
            .delete_trashed_message(&owner, generation, NATIVE, TRASH)
            .await,
        Err(MailError::Conflict)
    );
    assert_eq!(
        client
            .delete_trashed_message(&owner, generation, NATIVE, DESTINATION)
            .await,
        Err(MailError::Validation)
    );
    client
        .delete_trashed_message(&owner, generation, NATIVE, TRASH)
        .await
        .unwrap();
    client
        .delete_trashed_message(&owner, generation, NATIVE, TRASH)
        .await
        .unwrap();
    server.verify().await;
}

/// Проверяет флаги, перенос между собственными папками и отказ между разными ящиками.
#[tokio::test]
async fn changes_flags_and_moves_only_within_the_current_mailbox() {
    let path = format!("mail/messages/{NATIVE}");
    let mut steps = Vec::new();
    let mut flags = (false, false);
    for (action, next) in [
        ("read", (true, false)),
        ("star", (true, true)),
        ("unread", (false, true)),
        ("unstar", (false, false)),
    ] {
        steps.push(Step::get(A, &path, state(NATIVE, LOCAL, flags.0, flags.1)));
        steps.push(Step::post(
            A,
            format!("{path}/actions/{action}/invoke"),
            None,
            state(NATIVE, LOCAL, next.0, next.1),
        ));
        flags = next;
    }
    steps.extend([
        Step::get(A, &path, state(NATIVE, LOCAL, false, false)),
        Step::get(
            A,
            format!("mail/folders/{DESTINATION}"),
            folder(DESTINATION, None, "Контракты"),
        ),
        Step::post(
            A,
            format!("{path}/actions/move/invoke"),
            Some(json!({"folder_uuid": DESTINATION})),
            state(NATIVE, DESTINATION, false, false),
        ),
        Step::get(A, &path, state(NATIVE, DESTINATION, false, false)),
        Step::get(
            A,
            format!("mail/folders/{INBOX}"),
            folder(INBOX, Some(ACCOUNT), "Внешняя"),
        ),
        Step::get(A, &path, state(NATIVE, DESTINATION, false, false)),
        Step::get(B, &path, Value::Null).status(404),
    ]);
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (a, a_generation) = server.login(&fixture, A);
    let (b, b_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    for (action, flags) in [
        (MessageAction::Read(true), (true, false)),
        (MessageAction::Star(true), (true, true)),
        (MessageAction::Read(false), (false, true)),
        (MessageAction::Star(false), (false, false)),
    ] {
        let updated = client
            .change_message(&a, a_generation, NATIVE, action)
            .await
            .unwrap();
        assert_eq!((updated.summary.read, updated.summary.starred), flags);
    }
    let moved = client
        .change_message(&a, a_generation, NATIVE, MessageAction::Move(DESTINATION))
        .await
        .unwrap();
    assert_eq!(moved.summary.folder_id, DESTINATION);
    assert_eq!(moved.summary.mailbox_id, None);
    assert_eq!(
        client
            .change_message(&a, a_generation, NATIVE, MessageAction::Move(INBOX))
            .await,
        Err(MailError::Validation)
    );
    assert_eq!(
        client
            .change_message_from_folder(&a, a_generation, NATIVE, LOCAL, MessageAction::Star(true))
            .await,
        Err(MailError::Conflict)
    );
    assert_eq!(
        client
            .change_message(&b, b_generation, NATIVE, MessageAction::Read(true))
            .await,
        Err(MailError::NotFound)
    );
    server.verify().await;
}

/// Проверяет потерю ответа и повтор с тем же UUID, а также отказ при занятом имени.
#[tokio::test]
async fn confirms_folder_creation_with_the_same_uuid_after_lost_reply() {
    let created = folder(NEW_FOLDER, Some(ACCOUNT), "Новая папка");
    let path = format!("mail/folders/{NEW_FOLDER}");
    let duplicate_path = format!("mail/folders/{CONFLICT_FOLDER}");
    let server = Server::start(vec![
        Step::get(A, &path, Value::Null).status(404),
        Step::post(A, "mail/folders/", Some(json!({
            "uuid": NEW_FOLDER, "external_account_uuid": ACCOUNT, "kind": "custom", "name": "Новая папка",
        })), Value::Null).lost(),
        Step::get(A, &path, created.clone()),
        Step::get(A, &path, created),
        Step::get(A, &duplicate_path, Value::Null).status(404),
        Step::post(A, "mail/folders/", Some(json!({
            "uuid": CONFLICT_FOLDER, "external_account_uuid": null, "kind": "custom", "name": "Существующая",
        })), Value::Null).status(409),
        Step::get(A, &duplicate_path, Value::Null).status(404),
        Step::get(A, &duplicate_path, Value::Null).status(404),
        Step::post(A, "mail/folders/", Some(json!({
            "uuid": CONFLICT_FOLDER, "external_account_uuid": null, "kind": "custom", "name": "Собственная",
        })), folder(CONFLICT_FOLDER, None, "Собственная")).status(201),
    ]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let create = CreateFolder {
        id: NEW_FOLDER,
        mailbox_id: Some(ACCOUNT),
        name: "  Новая папка  ".into(),
    };
    let saved = client
        .create_folder(&owner, generation, &create)
        .await
        .unwrap();
    assert_eq!(saved.id, NEW_FOLDER);
    assert_eq!(saved.mailbox_id, Some(ACCOUNT));
    assert_eq!(
        client
            .create_folder(&owner, generation, &create)
            .await
            .unwrap(),
        saved
    );
    let mut local = CreateFolder {
        id: CONFLICT_FOLDER,
        mailbox_id: None,
        name: "Существующая".into(),
    };
    assert_eq!(
        client.create_folder(&owner, generation, &local).await,
        Err(MailError::Conflict)
    );
    local.name = "Собственная".into();
    assert_eq!(
        client
            .create_folder(&owner, generation, &local)
            .await
            .unwrap()
            .mailbox_id,
        None
    );
    server.verify().await;
}

/// Проверяет сверку шедшей команды и отсутствие POST, когда повтор уже видит нужный флаг.
#[tokio::test]
async fn checks_unknown_message_change_before_retry_and_maps_http_rejections() {
    let path = format!("mail/messages/{NATIVE}");
    let action = format!("{path}/actions/star/invoke");
    let before = state(NATIVE, LOCAL, true, false);
    let after = state(NATIVE, LOCAL, true, true);
    let rejections = [
        (401, MailError::Unauthorized),
        (403, MailError::Forbidden),
        (422, MailError::Validation),
        (404, MailError::NotFound),
        (409, MailError::Conflict),
        (429, MailError::Temporary),
    ];
    let mut steps = Vec::new();
    for (status, _) in &rejections {
        steps.push(Step::get(A, &path, before.clone()));
        steps.push(Step::post(A, &action, None, Value::Null).status(*status));
    }
    steps.extend([
        Step::get(A, &path, before.clone()),
        Step::post(A, &action, None, Value::Null).status(503),
        Step::get(A, &path, before),
        Step::get(A, &path, after),
    ]);
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for (_, error) in rejections {
        assert_eq!(
            client
                .change_message(&owner, generation, NATIVE, MessageAction::Star(true))
                .await,
            Err(error)
        );
    }
    assert_eq!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Star(true))
            .await,
        Err(MailError::UnknownWrite)
    );
    assert!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Star(true))
            .await
            .unwrap()
            .summary
            .starred
    );
    server.verify().await;
}

/// Проверяет, что ответ на POST от завершённого входа не поступает в новый.
#[tokio::test]
async fn discards_write_confirmation_after_logout_and_deduplicates_pending_actions() {
    let path = format!("mail/messages/{NATIVE}");
    let (accepted, ready) = oneshot::channel();
    let (resume, delayed) = oneshot::channel();
    let after = state(NATIVE, LOCAL, true, false);
    let mut post = Step::post(
        A,
        format!("{path}/actions/read/invoke"),
        None,
        after.clone(),
    );
    post.pause = Some((accepted, delayed));
    let server = Server::start(vec![
        Step::get(A, &path, state(NATIVE, LOCAL, false, false)),
        post,
        Step::get(A, &path, after),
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
                .change_message(&owner, generation, NATIVE, MessageAction::Read(true))
                .await
        })
    };
    timeout(TIMEOUT, ready)
        .await
        .expect("POST письма не дошёл до сервера")
        .unwrap();
    assert_eq!(
        client
            .change_message(&owner, generation, NATIVE, MessageAction::Star(true))
            .await,
        Err(MailError::Busy)
    );
    fixture.auth.logout_generation(&owner, generation).unwrap();
    let (next, generation) = server.login(&fixture, A);
    resume.send(()).unwrap();
    assert_eq!(
        pending.await.unwrap(),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    assert!(
        client
            .get_message(&next, generation, NATIVE)
            .await
            .unwrap()
            .summary
            .read
    );
    server.verify().await;
}
