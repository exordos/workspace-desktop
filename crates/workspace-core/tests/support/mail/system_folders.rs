//! Проверяет подготовку служебных папок через локальный HTTPS.
//! Сценарии покрывают границы ящика, коллизию имени, гонку и потерю ответа.

use super::*;

const FOLDERS: &str = "mail/folders/";

/// Создаёт строку ответа Workspace для папки нужного типа.
fn folder(id: Uuid, mailbox: Option<Uuid>, kind: &str, name: &str) -> Value {
    json!({
        "uuid": id, "project_id": "project", "external_account_uuid": mailbox,
        "kind": kind, "name": name, "unread_count": 0,
    })
}

/// Ожидает POST служебной папки в тестовом ящике.
fn create(kind: &str, name: &str, response: Value) -> Step {
    Step::post(
        A,
        FOLDERS,
        Some(json!({"external_account_uuid": ACCOUNT, "kind": kind, "name": name})),
        response,
    )
    .status(201)
}

/// Берёт уже импортированную папку выбранного ящика по виду независимо от названия.
#[tokio::test]
async fn reuses_system_folder_of_the_requested_mailbox() {
    let server = Server::start(vec![Step::get(
        A,
        FOLDERS,
        json!([
            folder(FIRST, Some(DISABLED), "drafts", "Drafts"),
            folder(SECOND, None, "drafts", "Drafts"),
            folder(THIRD, Some(ACCOUNT), "custom", "Drafts"),
            folder(INBOX, Some(ACCOUNT), "drafts", "Entwürfe"),
        ]),
    )])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for (mailbox, kind) in [
        (ACCOUNT, FolderKind::Custom),
        (Uuid::nil(), FolderKind::Drafts),
    ] {
        assert_eq!(
            client
                .ensure_system_folder(&owner, generation, mailbox, kind)
                .await,
            Err(MailError::Validation),
        );
    }
    let result = client
        .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Drafts)
        .await
        .unwrap();
    assert_eq!((result.id, result.name.as_str()), (INBOX, "Entwürfe"));
    server.verify().await;
}

/// При совпадении имени с пользовательской папкой подбирает свободное имя в том же ящике.
#[tokio::test]
async fn preserves_custom_folders_when_picking_a_system_name() {
    let plain = folder(FIRST, Some(ACCOUNT), "custom", "Drafts");
    let in_other_mailbox = folder(SECOND, Some(DISABLED), "custom", "Drafts (Workspace 2)");
    let concurrent = folder(THIRD, Some(ACCOUNT), "custom", "Drafts (Workspace)");
    let system = folder(INBOX, Some(ACCOUNT), "drafts", "Drafts (Workspace 2)");
    let server = Server::start(vec![
        Step::get(A, FOLDERS, json!([plain, in_other_mailbox])),
        create("drafts", "Drafts (Workspace)", Value::Null).status(409),
        Step::get(A, FOLDERS, json!([plain, in_other_mailbox, concurrent])),
        create("drafts", "Drafts (Workspace 2)", system.clone()),
        Step::get(
            A,
            FOLDERS,
            json!([plain, in_other_mailbox, concurrent, system]),
        ),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for _ in 0..2 {
        let result = client
            .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Drafts)
            .await
            .unwrap();
        assert_eq!(result.id, INBOX);
        assert_eq!(result.name, "Drafts (Workspace 2)");
    }
    server.verify().await;
}

/// После отказа при гонке использует папку «Отправленные», которую успел импортировать сервер.
#[tokio::test]
async fn accepts_the_sent_folder_created_by_concurrent_import() {
    let other_sent = folder(FIRST, Some(DISABLED), "sent", "Sent");
    let imported = folder(SECOND, Some(ACCOUNT), "sent", "Sent Items");
    let server = Server::start(vec![
        Step::get(A, FOLDERS, json!([other_sent])),
        create("sent", "Sent (Workspace)", Value::Null).status(422),
        Step::get(A, FOLDERS, json!([other_sent, imported])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let result = server
        .client(&fixture)
        .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Sent)
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    assert_eq!(result.kind, FolderKind::Sent);
    server.verify().await;
}

/// Когда ответ пропал, а запись ещё не видна, повтор сначала ищет папку и не создаёт вторую.
#[tokio::test]
async fn retry_checks_for_the_existing_system_folder_after_lost_reply() {
    let sent = folder(SECOND, Some(ACCOUNT), "sent", "Sent (Workspace)");
    let server = Server::start(vec![
        Step::get(A, FOLDERS, json!([])),
        create("sent", "Sent (Workspace)", Value::Null).lost(),
        Step::get(A, FOLDERS, json!([])),
        Step::get(A, FOLDERS, json!([sent])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Sent)
            .await,
        Err(MailError::UnknownWrite),
    );
    let result = client
        .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Sent)
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    server.verify().await;
}

/// Ответ создания подтверждает результат только для текущего проекта, ящика и вида папки.
#[tokio::test]
async fn rejects_success_with_an_unrelated_folder() {
    let mut wrong_project = folder(THIRD, Some(ACCOUNT), "drafts", "Drafts (Workspace)");
    wrong_project["project_id"] = json!("other");
    let mut steps = vec![];
    for response in [
        folder(FIRST, Some(DISABLED), "drafts", "Drafts (Workspace)"),
        folder(SECOND, Some(ACCOUNT), "custom", "Drafts (Workspace)"),
        wrong_project,
    ] {
        steps.extend([
            Step::get(A, FOLDERS, json!([])),
            create("drafts", "Drafts (Workspace)", response),
            Step::get(A, FOLDERS, json!([])),
        ]);
    }
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    for _ in 0..3 {
        assert_eq!(
            client
                .ensure_system_folder(&owner, generation, ACCOUNT, FolderKind::Drafts)
                .await,
            Err(MailError::UnknownWrite),
        );
    }
    server.verify().await;
}
