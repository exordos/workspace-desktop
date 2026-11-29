//! Проверяет авторитетную сводку и публикацию изменений после записи общего курсора.

use super::*;
use workspace_core::{
    mail::{InboxSummary, MailChange, MailChangeKind, MailResource},
    messenger::SOURCE_ID,
    storage::{Cursor, Storage},
    sync::{ApplyOutcome, Event, Sync, SyncChange, SyncUpdate},
};

/// Возвращает папку со счётчиком, который сервер отдал одному владельцу.
fn folder(id: Uuid, mailbox: Option<Uuid>, kind: &str, count: u64) -> Value {
    json!({"uuid": id, "project_id": "project", "external_account_uuid": mailbox,
        "name": "Папка", "kind": kind, "unread_count": count})
}

/// Проверяет фильтр по Inbox, несколько ящиков, пустую сводку и границу поколения.
#[tokio::test]
async fn reads_authoritative_inbox_counts_for_each_workspace_session() {
    let path = "mail/folders/?kind=inbox";
    let two_inboxes = json!([
        folder(INBOX, Some(ACCOUNT), "inbox", 2),
        folder(LOCAL, None, "inbox", 7)
    ]);
    let (accepted, ready) = oneshot::channel();
    let (resume, delayed) = oneshot::channel();
    let mut late = Step::get(A, path, two_inboxes.clone());
    late.pause = Some((accepted, delayed));
    let foreign_kind = json!([folder(LOCAL, None, "sent", 8)]);
    let server = Server::start(vec![
        Step::get(A, path, two_inboxes),
        Step::get(B, path, json!([])),
        Step::get(B, path, foreign_kind),
        late,
        Step::get(A, path, json!([folder(INBOX, Some(ACCOUNT), "inbox", 1)])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let (other, other_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    assert_eq!(
        client.inbox_summary(&owner, generation).await,
        Ok(InboxSummary { unread_count: 9 })
    );
    assert_eq!(
        client.inbox_summary(&other, other_generation).await,
        Ok(InboxSummary { unread_count: 0 })
    );
    assert_eq!(
        client.inbox_summary(&other, other_generation).await,
        Err(MailError::InvalidResponse)
    );
    let pending = {
        let client = client.clone();
        let owner = owner.clone();
        tokio::spawn(async move { client.inbox_summary(&owner, generation).await })
    };
    timeout(TIMEOUT, ready).await.unwrap().unwrap();
    fixture.auth.logout_generation(&owner, generation).unwrap();
    let (owner, next) = server.login(&fixture, A);
    resume.send(()).unwrap();
    assert_eq!(
        pending.await.unwrap(),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    assert_eq!(
        client.inbox_summary(&owner, next).await,
        Ok(InboxSummary { unread_count: 1 })
    );
    server.verify().await;
}

/// Проверяет откат SQLite, повтор журнала и изоляцию между двумя владельцами.
#[test]
fn publishes_mail_updates_only_after_shared_cursor_commit() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let a = fixture.login(A);
    let b = fixture.login(B);
    let (gen_a, gen_b) = (generation(&fixture, &a), generation(&fixture, &b));
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("mail-events.sqlite");
    let storage = Arc::new(Storage::open(&database).unwrap());
    let db = rusqlite::Connection::open(&database).unwrap();
    let sync = Sync::new(fixture.auth.clone(), storage);
    let mut updates = sync.subscribe();
    let cursor = Cursor {
        epoch_generation: "shared".into(),
        epoch_version: 5,
    };
    let change = MailChange {
        resource: MailResource::Message,
        id: FIRST,
        kind: MailChangeKind::Created,
        folder_id: Some(INBOX),
        mailbox_id: Some(ACCOUNT),
    };
    let event = Event::MailChanged {
        cursor: cursor.clone(),
        change,
    };

    db.execute_batch("CREATE TRIGGER fail_mail_cursor BEFORE INSERT ON sync_cursors BEGIN SELECT RAISE(FAIL, 'fixture'); END;").unwrap();
    assert!(sync.apply(&a, gen_a, SOURCE_ID, event.clone()).is_err());
    assert_eq!(sync.cursor(&a, SOURCE_ID).unwrap(), None);
    assert!(updates.is_empty());
    db.execute_batch("DROP TRIGGER fail_mail_cursor").unwrap();

    assert_eq!(
        sync.apply(&a, gen_a, SOURCE_ID, event.clone()).unwrap(),
        ApplyOutcome::Applied
    );
    assert_eq!(sync.cursor(&a, SOURCE_ID).unwrap(), Some(cursor.clone()));
    assert_eq!(sync.cursor(&b, SOURCE_ID).unwrap(), None);
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: a.clone(),
            generation: gen_a,
            change: SyncChange::MailChanged(change)
        }
    );
    assert_eq!(
        sync.apply(&a, gen_a, SOURCE_ID, event.clone()).unwrap(),
        ApplyOutcome::Duplicate
    );
    assert!(updates.is_empty());
    assert_eq!(
        sync.apply(&b, gen_b, SOURCE_ID, event.clone()).unwrap(),
        ApplyOutcome::Applied
    );
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: b.clone(),
            generation: gen_b,
            change: SyncChange::MailChanged(change)
        }
    );

    fixture.auth.logout_generation(&a, gen_a).unwrap();
    let later_version = Event::MailChanged {
        cursor: Cursor {
            epoch_version: 6,
            ..cursor.clone()
        },
        change,
    };
    assert!(sync.apply(&a, gen_a, SOURCE_ID, later_version).is_err());
    assert_eq!(sync.cursor(&a, SOURCE_ID).unwrap(), Some(cursor));
    assert!(updates.is_empty());
}

/// Выбирает поколение указанной сессии из общего снимка авторизации.
fn generation(fixture: &Fixture, owner: &OwnerContext) -> SessionGeneration {
    fixture
        .auth
        .snapshot()
        .into_iter()
        .find(|entry| &entry.context == owner)
        .unwrap()
        .generation
}
