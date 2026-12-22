//! Проверяет создание календаря, изменение и перенос события через локальный HTTPS.

use super::{FIRST, Fixture, SECOND, Server, Step, calendar, event};
use serde_json::json;
use workspace_core::calendar::CalendarEventUpdate;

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
