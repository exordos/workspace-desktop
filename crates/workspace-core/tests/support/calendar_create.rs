//! Проверяет создание личного события и сверку неопределённой записи через локальный HTTPS.

use super::{FIRST, Fixture, SECOND, Server, Step, calendar, event};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::oneshot, time::timeout};
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    calendar::{CalendarCreateError, CalendarEventDraft},
};

const START: &str = "2026-03-29T00:30:00Z";
const END: &str = "2026-03-29T01:30:00Z";
const TITLE: &str = "Разовое событие";
const EVENTS_PATH: &str = "calendar/events/";

/// Возвращает черновик с фиксированным значением каждого поля.
fn draft() -> CalendarEventDraft {
    CalendarEventDraft::new(SECOND, FIRST, TITLE.into(), START.into(), END.into()).unwrap()
}

/// Подготавливает чтение метаданных владельца перед POST.
fn calendar_step(row: Value) -> Step {
    Step::ok(format!("calendar/calendars/{FIRST}"), row)
}

/// Возвращает ответ о доступном личном календаре.
fn writable_calendar() -> Step {
    calendar_step(calendar(FIRST, "Личный"))
}

/// Ожидает точный JSON, включая исходные значения UTC и обязательный UUID.
fn post() -> Step {
    Step::ok(EVENTS_PATH, json!(null)).post(json!({
        "uuid": SECOND,
        "calendar_uuid": FIRST,
        "payload": {"kind": "event", "title": TITLE, "starts_at": START, "ends_at": END},
    }))
}

/// Возвращает созданное событие в нормализованном серверном формате UTC.
fn saved_event() -> Value {
    event(
        SECOND,
        "2026-03-29T00:30:00.000000Z",
        "2026-03-29T01:30:00.000000Z",
        TITLE,
    )
}

/// Подготавливает ответ на чтение записи по UUID.
fn lookup(body: Value) -> Step {
    Step::ok(format!("{EVENTS_PATH}{SECOND}"), body)
}

/// Возвращает подтверждённое отсутствие записи, которое разрешает повтор.
fn missing() -> Step {
    lookup(json!(null)).status(404, r#"{"type":"RecordNotFound"}"#)
}

/// Отправляет тело на штатный endpoint и принимает подтверждённое создание.
#[tokio::test]
async fn calendar_create_accepts_created_event_with_normalized_utc() {
    let server = Server::start(vec![
        writable_calendar(),
        post().status(201, saved_event().to_string()),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let result = server
        .client(&fixture)
        .create_event(&owner, generation, &draft())
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    assert_eq!(result.calendar_id, FIRST);
    assert_eq!(result.title, TITLE);
    server.verify().await;
}

/// Запрещает POST для импортированного и read-only календарей и передаёт серверный отказ.
#[tokio::test]
async fn calendar_create_checks_confirmed_personal_permissions() {
    let mut imported = calendar(FIRST, "импортированный");
    imported["external_account_uuid"] = json!(SECOND);
    imported["primary"] = json!(true);
    let mut read_only = calendar(FIRST, "только чтение");
    read_only["read_only"] = json!(true);
    let server = Server::start(vec![
        calendar_step(imported),
        calendar_step(read_only),
        writable_calendar(),
        post().status(403, "{}"),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    for _ in 0..3 {
        assert_eq!(
            client.create_event(&owner, generation, &draft()).await,
            Err(CalendarCreateError::Forbidden)
        );
    }
    server.verify().await;
}

/// При потере ответа выдаёт уже записанное событие без повторного POST.
#[tokio::test]
async fn calendar_create_recovers_lost_response_after_write() {
    let server = Server::start(vec![
        writable_calendar(),
        post().disconnect(),
        lookup(saved_event()),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let result = server
        .client(&fixture)
        .create_event(&owner, generation, &draft())
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    server.verify().await;
}

/// После потери ответа без записи повторяет ровно то же тело и сверяет конфликт.
#[tokio::test]
async fn calendar_create_retries_same_payload_after_confirmed_missing() {
    let server = Server::start(vec![
        writable_calendar(),
        post().disconnect(),
        missing(),
        post().status(409, "{}"),
        lookup(saved_event()),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let result = server
        .client(&fixture)
        .create_event(&owner, generation, &draft())
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    server.verify().await;
}

/// Сверяет неожиданный 201, сохраняет UUID при ошибке сверки и начинает повтор с GET.
#[tokio::test]
async fn calendar_create_reopens_ambiguous_attempt_with_lookup_before_any_post() {
    let server = Server::start(vec![
        writable_calendar(),
        post().status(201, "unreadable"),
        lookup(json!(null)).status(404, "<html>missing route</html>"),
        lookup(saved_event()),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let draft = draft();
    assert_eq!(
        client.create_event(&owner, generation, &draft).await,
        Err(CalendarCreateError::UnknownOutcome(SECOND))
    );
    let result = client
        .retry_create_event(&owner, generation, &draft)
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    server.verify().await;
}

/// Отклоняет запись, если UUID, календарь, заголовок или времена отличаются.
#[tokio::test]
async fn calendar_create_rejects_mismatch_during_reconciliation() {
    let wrong_uuid = event(FIRST, START, END, TITLE);
    let mut wrong_calendar = saved_event();
    wrong_calendar["calendar_uuid"] = json!(SECOND);
    let wrong_title = event(SECOND, START, END, "другой заголовок");
    let wrong_start = event(SECOND, "2026-03-29T00:00:00Z", END, TITLE);
    let wrong_end = event(SECOND, START, "2026-03-29T02:00:00Z", TITLE);
    let mut steps = Vec::new();
    for row in [
        wrong_uuid,
        wrong_calendar,
        wrong_title,
        wrong_start,
        wrong_end,
    ] {
        steps.extend([writable_calendar(), post().status(500, "{}"), lookup(row)]);
    }
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    for _ in 0..5 {
        assert_eq!(
            client.create_event(&owner, generation, &draft()).await,
            Err(CalendarCreateError::Conflict)
        );
    }
    server.verify().await;
}

/// Отбрасывает запоздалый POST и не продолжает сверку после выхода из поколения.
#[tokio::test]
async fn calendar_create_does_not_reconcile_after_logout() {
    let (ready, arrived) = oneshot::channel();
    let (release, response) = oneshot::channel();
    let mut delayed = post().status(500, "{}");
    delayed.pause = Some((ready, response));
    let server = Server::start(vec![writable_calendar(), delayed]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    let request_owner = owner.clone();
    let request = tokio::spawn(async move {
        client
            .create_event(&request_owner, generation, &draft())
            .await
    });
    timeout(Duration::from_secs(10), arrived)
        .await
        .expect("Calendar did not send the event POST")
        .unwrap();
    fixture.auth.logout_generation(&owner, generation).unwrap();
    release.send(()).unwrap();
    assert_eq!(
        request.await.unwrap(),
        Err(CalendarCreateError::Auth(AuthError::SessionUnavailable))
    );
    server.verify().await;
}

/// Проверяет длину по символам, UUID, UTC Z и строгий порядок начала и конца.
#[test]
fn calendar_create_draft_validates_required_fields() {
    for (id, calendar_id, title, start, end) in [
        (Uuid::nil(), FIRST, TITLE.into(), START, END),
        (SECOND, Uuid::nil(), TITLE.into(), START, END),
        (SECOND, FIRST, String::new(), START, END),
        (SECOND, FIRST, "ё".repeat(1025), START, END),
        (
            SECOND,
            FIRST,
            TITLE.into(),
            "2026-03-29T01:30:00+01:00",
            END,
        ),
        (SECOND, FIRST, TITLE.into(), END, END),
        (SECOND, FIRST, TITLE.into(), END, START),
    ] {
        assert_eq!(
            CalendarEventDraft::new(id, calendar_id, title, start.into(), end.into()),
            Err(CalendarCreateError::Validation)
        );
    }
    assert!(
        CalendarEventDraft::new(SECOND, FIRST, "ё".repeat(1024), START.into(), END.into()).is_ok()
    );
}

/// После отказа в повторе сохраняет UUID первой попытки, которая ещё может завершиться.
#[tokio::test]
async fn calendar_create_preserves_attempt_after_repeated_post_is_rejected() {
    let mut steps = Vec::new();
    for status in [403, 422, 409] {
        steps.extend([
            writable_calendar(),
            post().disconnect(),
            missing(),
            post().status(status, "{}"),
            missing(),
        ]);
    }
    let server = Server::start(steps).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let client = server.client(&fixture);
    for _ in 0..3 {
        assert_eq!(
            client.create_event(&owner, generation, &draft()).await,
            Err(CalendarCreateError::UnknownOutcome(SECOND))
        );
    }
    server.verify().await;
}

/// При возобновлении подтверждает прежнюю запись, даже если доступ к календарю изменился.
#[tokio::test]
async fn calendar_create_recovers_prior_attempt_if_retry_preflight_is_rejected() {
    let server = Server::start(vec![
        missing(),
        writable_calendar().status(403, "{}"),
        lookup(saved_event()),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture);
    let result = server
        .client(&fixture)
        .retry_create_event(&owner, generation, &draft())
        .await
        .unwrap();
    assert_eq!(result.id, SECOND);
    server.verify().await;
}
