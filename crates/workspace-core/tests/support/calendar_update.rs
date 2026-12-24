//! Проверяет создание календаря, изменение и перенос события через локальный HTTPS.

use super::{FIRST, Fixture, SECOND, Server, Step, TOKEN, calendar, event};
use serde_json::json;
use uuid::Uuid;
use workspace_core::calendar::{CalendarCreateError, CalendarEventUpdate};
use workspace_core::context::SessionGeneration;

const START: &str = "2026-03-29T00:30:00Z";
const END: &str = "2026-03-29T01:30:00Z";

/// Проверяет штатные пути и тела всех трёх операций записи.
#[tokio::test]
async fn calendar_write_trio_uses_internal_endpoints() {
    let original = event(SECOND, START, END, "До");
    let updated = event(SECOND, START, END, "После");
    let mut moved = updated.clone();
    moved["calendar_uuid"] = json!(SECOND);
    let server = Server::start(vec![
        Step::ok("calendar/calendars/", calendar(SECOND, "Новый")).post(json!({"uuid": SECOND, "name": "Новый"})).status(201, calendar(SECOND, "Новый").to_string()),
        Step::ok(format!("calendar/calendars/{FIRST}"), calendar(FIRST, "Личный")),
        Step::ok(format!("calendar/events/{SECOND}"), updated.clone()).put(json!({"payload": {"kind":"event", "title":"После", "starts_at":START, "ends_at":END, "description":null, "location":null}})),
        Step::ok(format!("calendar/calendars/{FIRST}"), calendar(FIRST, "Личный")),
        Step::ok(format!("calendar/calendars/{SECOND}"), calendar(SECOND, "Новый")),
        Step::ok(format!("calendar/events/{SECOND}"), updated),
        Step::ok(format!("calendar/events/{SECOND}/actions/move/invoke"), moved.clone()).post(json!({"calendar_uuid": SECOND})),
    ]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .create_calendar(&owner, generation, SECOND, "Новый")
            .await
            .unwrap()
            .id,
        SECOND
    );
    let source = workspace_core::calendar::CalendarEvent {
        id: SECOND,
        calendar_id: FIRST,
        owner_user_id: None,
        participant_ids: None,
        participants_can_edit: None,
        title: original["payload"]["title"].as_str().unwrap().into(),
        starts_at: START.into(),
        ends_at: END.into(),
        description: None,
        location: None,
    };
    let update =
        CalendarEventUpdate::new(&source, "После".into(), START.into(), END.into()).unwrap();
    let result = client
        .update_event(&owner, generation, &source, &update)
        .await
        .unwrap();
    assert_eq!(result.title, "После");
    assert_eq!(
        client
            .move_event(&owner, generation, &result, SECOND)
            .await
            .unwrap()
            .calendar_id,
        SECOND
    );
    server.verify().await;
}

/// Подтверждает неопределённое создание одним чтением и отвергает несовпадающий снимок.
#[tokio::test]
async fn calendar_creation_reconciles_exact_id_without_another_post() {
    let catalog_path = "calendar/calendars/?page_limit=100";
    let server = Server::start(vec![
        Step::ok("calendar/calendars/", calendar(SECOND, "Личный"))
            .post(json!({"uuid": SECOND, "name": "Личный"}))
            .status(503, ""),
        Step::ok(catalog_path, json!([calendar(FIRST, "Личный")])),
        Step::ok(catalog_path, json!([calendar(SECOND, "Личный")])),
        Step::ok(catalog_path, json!([calendar(SECOND, "Другое имя")])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .create_calendar(&owner, generation, SECOND, "Личный")
            .await,
        Err(CalendarCreateError::UnknownOutcome(SECOND))
    );
    assert_eq!(
        client
            .confirm_calendar_creation(&owner, generation, SECOND, "Личный")
            .await,
        Ok(None)
    );
    let confirmed = client
        .confirm_calendar_creation(&owner, generation, SECOND, "Личный")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(confirmed.id, SECOND);
    assert_eq!(
        client
            .confirm_calendar_creation(&owner, generation, SECOND, "Личный")
            .await,
        Err(CalendarCreateError::Conflict)
    );
    server.verify().await;
}

/// Явный повтор читает прежний UUID и понимает поздний ответ первой попытки.
#[tokio::test]
async fn calendar_creation_retry_uses_the_same_uuid_after_late_conflict() {
    let name = "Личный";
    let catalog_path = "calendar/calendars/?page_limit=100";
    let post = || {
        Step::ok("calendar/calendars/", calendar(SECOND, name))
            .post(json!({"uuid": SECOND, "name": name}))
    };
    let server = Server::start(vec![
        post().status(503, ""),
        Step::ok(catalog_path, json!([])),
        Step::ok(catalog_path, json!([])),
        post().status(409, ""),
        Step::ok(catalog_path, json!([calendar(SECOND, name)])),
        Step::ok(catalog_path, json!([calendar(SECOND, name)])),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .create_calendar(&owner, generation, SECOND, name)
            .await,
        Err(CalendarCreateError::UnknownOutcome(SECOND))
    );
    assert_eq!(
        client
            .confirm_calendar_creation(&owner, generation, SECOND, name)
            .await,
        Ok(None)
    );
    let created = client
        .retry_create_calendar(&owner, generation, SECOND, name)
        .await
        .unwrap();
    assert_eq!(created.id, SECOND);
    assert_eq!(
        client
            .retry_create_calendar(&owner, generation, SECOND, name)
            .await,
        Ok(created)
    );
    server.verify().await;
}

/// После неизвестного переноса сверяет права и снимок в любом из двух календарей.
#[tokio::test]
async fn calendar_move_confirmation_reads_source_and_destination_without_post() {
    let event_path = format!("calendar/events/{SECOND}");
    let original = event(SECOND, START, END, "Встреча");
    let mut moved = original.clone();
    moved["calendar_uuid"] = json!(SECOND);
    let mut denied = calendar(SECOND, "Новый");
    denied["read_only"] = json!(true);
    let source = || {
        Step::ok(
            format!("calendar/calendars/{FIRST}"),
            calendar(FIRST, "Личный"),
        )
    };
    let destination = || {
        Step::ok(
            format!("calendar/calendars/{SECOND}"),
            calendar(SECOND, "Новый"),
        )
    };
    let server = Server::start(vec![
        Step::ok(&event_path, original.clone()),
        Step::ok(
            "calendar/calendars/?page_limit=100",
            json!([calendar(FIRST, "Личный")]),
        ),
        source(),
        destination(),
        Step::ok(&event_path, original),
        source(),
        destination(),
        Step::ok(&event_path, moved),
        source(),
        destination(),
        Step::ok(&event_path, event(SECOND, START, END, "Изменённая")),
        source(),
        Step::ok(format!("calendar/calendars/{SECOND}"), denied),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let snapshot = client
        .event(&owner, generation, SECOND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client
            .confirm_event_move(&owner, generation, &snapshot, SECOND)
            .await,
        Ok(Some(snapshot.clone()))
    );
    assert_eq!(
        client
            .confirm_event_move(&owner, generation, &snapshot, SECOND)
            .await
            .unwrap()
            .unwrap()
            .calendar_id,
        SECOND
    );
    assert_eq!(
        client
            .confirm_event_move(&owner, generation, &snapshot, SECOND)
            .await,
        Err(CalendarCreateError::Conflict)
    );
    assert_eq!(
        client
            .confirm_event_move(&owner, generation, &snapshot, SECOND)
            .await,
        Err(CalendarCreateError::Forbidden)
    );
    server.verify().await;
}

/// Проверяет, что незаписываемая цель и изменённый исходный снимок блокируют POST переноса.
#[tokio::test]
async fn calendar_move_rejects_stale_event_or_unwritable_destination_before_post() {
    let source_path = format!("calendar/calendars/{FIRST}");
    let destination_path = format!("calendar/calendars/{SECOND}");
    let event_path = format!("calendar/events/{SECOND}");
    let mut unwritable = calendar(SECOND, "Архив");
    unwritable["read_only"] = json!(true);
    let server = Server::start(vec![
        Step::ok(&event_path, event(SECOND, START, END, "Исходное")),
        Step::ok(
            "calendar/calendars/?page_limit=100",
            json!([calendar(FIRST, "Личный")]),
        ),
        Step::ok(&source_path, calendar(FIRST, "Личный")),
        Step::ok(&destination_path, unwritable),
        Step::ok(&source_path, calendar(FIRST, "Личный")),
        Step::ok(&destination_path, calendar(SECOND, "Цель")),
        Step::ok(&event_path, event(SECOND, START, END, "Изменённое")),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let snapshot = client
        .event(&owner, generation, SECOND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client
            .move_event(&owner, generation, &snapshot, FIRST)
            .await,
        Err(CalendarCreateError::Validation)
    );
    assert!(matches!(
        client
            .move_event(
                &owner,
                SessionGeneration(generation.0 + 1),
                &snapshot,
                SECOND
            )
            .await,
        Err(CalendarCreateError::Auth(_))
    ));
    assert_eq!(
        client
            .move_event(&owner, generation, &snapshot, SECOND)
            .await,
        Err(CalendarCreateError::Forbidden)
    );
    assert_eq!(
        client
            .move_event(&owner, generation, &snapshot, SECOND)
            .await,
        Err(CalendarCreateError::Conflict)
    );
    server.verify().await;
}

/// Разрешает только актуальный состав организатора и не посылает PUT с чужим UUID.
#[tokio::test]
async fn calendar_participant_changes_validate_current_roster_and_available_invitees() {
    let peer = Uuid::from_u128(10);
    let other = Uuid::from_u128(11);
    let organizer = Uuid::parse_str(TOKEN).unwrap();
    let mut original = event(SECOND, START, END, "Встреча");
    original["owner_user_uuid"] = json!(organizer);
    original["participant_uuids"] = json!([peer]);
    original["participants_can_edit"] = json!(false);
    let mut updated = original.clone();
    updated["participant_uuids"] = json!([]);
    updated["participants_can_edit"] = json!(false);
    let event_path = format!("calendar/events/{SECOND}");
    let catalog = || {
        Step::ok(
            "calendar/calendars/?page_limit=100",
            json!([calendar(FIRST, "Личный")]),
        )
    };
    let selected = || {
        Step::ok(
            format!("calendar/calendars/{FIRST}"),
            calendar(FIRST, "Личный"),
        )
    };
    let invitees = || {
        Step::ok(
            "calendar/participants/?page_limit=100",
            json!([{"uuid": peer}]),
        )
    };
    let source = || Step::ok(event_path.clone(), original.clone());
    let save = Step::ok(event_path.clone(), updated).put(json!({
        "payload": {"kind": "event", "title": "Встреча", "starts_at": START, "ends_at": END,
            "description": null, "location": null},
        "participant_uuids": [], "participants_can_edit": false,
    }));
    let server = Server::start(vec![
        source(),
        catalog(),
        selected(),
        source(),
        catalog(),
        invitees(),
        selected(),
        source(),
        catalog(),
        selected(),
        source(),
        catalog(),
        invitees(),
        save,
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let snapshot = client
        .event(&owner, generation, SECOND)
        .await
        .unwrap()
        .unwrap();
    let change = |ids| {
        CalendarEventUpdate::new(&snapshot, snapshot.title.clone(), START.into(), END.into())
            .unwrap()
            .with_participants(ids, false)
            .unwrap()
    };
    assert_eq!(
        client
            .update_event(&owner, generation, &snapshot, &change(vec![other]))
            .await,
        Err(CalendarCreateError::Validation)
    );
    let mut stale = snapshot.clone();
    stale.participants_can_edit = Some(true);
    assert_eq!(
        client
            .update_event(&owner, generation, &stale, &change(vec![]))
            .await,
        Err(CalendarCreateError::Conflict)
    );
    let saved = client
        .update_event(&owner, generation, &snapshot, &change(vec![]))
        .await
        .unwrap();
    assert_eq!(saved.participant_ids, Some(vec![]));
    assert_eq!(saved.participants_can_edit, Some(false));
    server.verify().await;
}
