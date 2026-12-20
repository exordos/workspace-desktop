//! Проверяет маршрутизацию подключений и почтовых изменений в общем журнале REST и WebSocket.

use serde_json::json;

use super::*;
use crate::{
    context::AccountId,
    mail::{MailChange, MailChangeKind, MailResource},
};

const ITEM: Uuid = Uuid::from_u128(100);
const FOLDER: Uuid = Uuid::from_u128(101);
const MAILBOX: Uuid = Uuid::from_u128(102);

/// Создаёт получателя событий и тестовый проект журнала.
fn owner() -> OwnerContext {
    OwnerContext {
        account_id: AccountId("account".into()),
        server: "https://example.test".into(),
        organization_id: "organization".into(),
        project_id: "project".into(),
        user_id: "recipient".into(),
    }
}

/// Воспроизводит конверт с отдельными UUID и снимком ресурса.
fn event(version: u64, object_type: &str, action: &str, kind: &str, snapshot: Value) -> Value {
    json!({
        "schema_version": 1, "uuid": Uuid::from_u128(u128::from(version)),
        "epoch_version": version, "epoch_generation": "shared", "project_id": "project",
        "user_uuid": "recipient", "object_type": object_type, "action": action,
        "payload": { "kind": kind, "uuid": ITEM, "snapshot": snapshot },
    })
}

/// Сигнал обновления одинаков после повтора REST и при доставке через WebSocket.
#[test]
fn decodes_mail_events_as_shared_invalidations_without_incoming_notification() {
    let events = vec![
        event(
            5,
            "external_account",
            "updated",
            "external_account.updated",
            json!({"uuid": ITEM, "project_id": "project", "provider": "imap_smtp"}),
        ),
        event(
            7,
            "mail_folder",
            "created",
            "mail.folder.created",
            json!({"uuid": ITEM, "external_account_uuid": MAILBOX, "unread_count": 3}),
        ),
        event(
            8,
            "mail_message",
            "created",
            "mail.message.created",
            json!({"uuid": ITEM, "folder_uuid": FOLDER, "external_account_uuid": MAILBOX, "delivery_status": "received", "subject": "Содержимое не должно попадать в Sync"}),
        ),
        event(
            9,
            "mail_draft",
            "deleted",
            "mail.draft.deleted",
            json!({"uuid": ITEM, "folder_uuid": FOLDER}),
        ),
    ];
    let expected = [
        (
            5,
            MailResource::Mailbox,
            MailChangeKind::Updated,
            None,
            Some(ITEM),
        ),
        (
            7,
            MailResource::Folder,
            MailChangeKind::Created,
            Some(ITEM),
            Some(MAILBOX),
        ),
        (
            8,
            MailResource::Message,
            MailChangeKind::Created,
            Some(FOLDER),
            Some(MAILBOX),
        ),
        (
            9,
            MailResource::Draft,
            MailChangeKind::Deleted,
            Some(FOLDER),
            None,
        ),
    ]
    .map(
        |(version, resource, kind, folder_id, mailbox_id)| Event::MailChanged {
            cursor: Cursor {
                epoch_generation: "shared".into(),
                epoch_version: version,
            },
            change: MailChange {
                resource,
                id: ITEM,
                kind,
                folder_id,
                mailbox_id,
            },
        },
    );
    let cursor = Cursor {
        epoch_generation: "shared".into(),
        epoch_version: 4,
    };
    assert_eq!(
        decode_page(events.clone(), &owner(), &cursor).unwrap(),
        expected
    );
    for (wire, expected) in events.into_iter().zip(expected) {
        let (decoded, incoming) = wire_event(wire, &owner(), "shared").unwrap();
        assert_eq!(decoded, expected);
        assert!(incoming.is_none());
    }
}

/// Отбрасывает чужой конверт и противоречащие ему поля снимка почтового ресурса.
#[test]
fn rejects_foreign_and_malformed_mail_event_snapshots() {
    let row = event(
        5,
        "mail_message",
        "updated",
        "mail.message.updated",
        json!({"uuid": ITEM, "project_id": "project"}),
    );
    for (key, foreign) in [("project_id", "other-project"), ("user_uuid", "other-user")] {
        let mut invalid = row.clone();
        invalid[key] = json!(foreign);
        assert!(matches!(
            wire_event(invalid, &owner(), "shared"),
            Err(SourceError::InvalidResponse)
        ));
    }
    for (key, invalid) in [
        ("uuid", json!(FOLDER)),
        ("folder_uuid", json!(Uuid::nil())),
        ("project_id", json!("other-project")),
        ("owner_user_uuid", json!("other-user")),
    ] {
        let mut wrong_snapshot = row.clone();
        wrong_snapshot["payload"]["snapshot"][key] = invalid;
        assert!(matches!(
            wire_event(wrong_snapshot, &owner(), "shared"),
            Err(SourceError::InvalidResponse)
        ));
    }
    let mut wrong_action = row;
    wrong_action["payload"]["kind"] = json!("mail.message.created");
    assert!(matches!(
        wire_event(wrong_action, &owner(), "shared"),
        Err(SourceError::InvalidResponse)
    ));
}

/// Направляет изменения Zulip, почты и остальных провайдеров разным получателям.
#[test]
fn routes_external_accounts_by_snapshot_provider() {
    let rows = [
        ("zulip", "created"),
        ("zulip", "updated"),
        ("zulip", "deleted"),
        ("imap_smtp", "updated"),
        ("caldav", "updated"),
        ("example", "updated"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (provider, action))| {
        event(
            index as u64 + 2,
            "external_account",
            action,
            &format!("external_account.{action}"),
            json!({"uuid": ITEM, "project_id": "project", "provider": provider}),
        )
    })
    .collect::<Vec<_>>();
    let after = Cursor {
        epoch_generation: "shared".into(),
        epoch_version: 1,
    };
    let cursor = |epoch_version| Cursor {
        epoch_version,
        ..after.clone()
    };
    let expected = [
        Event::Checkpoint(cursor(2)),
        Event::Checkpoint(cursor(3)),
        Event::Checkpoint(cursor(4)),
        Event::MailChanged {
            cursor: cursor(5),
            change: MailChange {
                resource: MailResource::Mailbox,
                id: ITEM,
                kind: MailChangeKind::Updated,
                folder_id: None,
                mailbox_id: Some(ITEM),
            },
        },
        Event::Checkpoint(cursor(6)),
        Event::Checkpoint(cursor(7)),
    ];
    assert_eq!(
        decode_page(rows.clone(), &owner(), &after).unwrap(),
        expected
    );
    for (row, expected) in rows.into_iter().zip(expected) {
        let (actual, notification) = wire_event(row, &owner(), "shared").unwrap();
        assert_eq!(actual, expected);
        assert!(notification.is_none());
    }
}

/// Не направляет событие без провайдера в почтовый раздел.
#[test]
fn unknown_external_account_provider_is_only_a_checkpoint() {
    let row = event(
        2,
        "external_account",
        "deleted",
        "external_account.deleted",
        json!({"uuid": ITEM, "project_id": "project"}),
    );
    let (decoded, notification) = wire_event(row, &owner(), "shared").unwrap();
    assert!(matches!(decoded, Event::Checkpoint(_)));
    assert!(notification.is_none());
}

/// Проверяет контекст и форму снимка Zulip до выдачи новой позиции источника.
#[test]
fn rejects_external_account_snapshot_with_wrong_scope_or_shape() {
    let row = event(
        2,
        "external_account",
        "updated",
        "external_account.updated",
        json!({"uuid": ITEM, "project_id": "project", "provider": "zulip"}),
    );
    for (pointer, value) in [
        ("/project_id", json!("other-project")),
        ("/user_uuid", json!("other-user")),
        ("/payload/kind", json!("external_account.deleted")),
        ("/payload/snapshot/uuid", json!(FOLDER)),
        ("/payload/snapshot/project_id", json!("other-project")),
        ("/payload/snapshot", Value::Null),
    ] {
        let mut invalid = row.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(matches!(
            wire_event(invalid, &owner(), "shared"),
            Err(SourceError::InvalidResponse)
        ));
    }
}
