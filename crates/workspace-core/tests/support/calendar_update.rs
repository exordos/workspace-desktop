//! Проверяет создание календаря, изменение и перенос события через локальный HTTPS.

use super::{FIRST, Fixture, SECOND, Server, Step, TOKEN, calendar, event};
use serde_json::json;
use uuid::Uuid;
use workspace_core::calendar::{CalendarCreateError, CalendarEventUpdate};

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
