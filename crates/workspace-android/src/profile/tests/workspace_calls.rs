//! Проверяет звонки через локальный Calls API и подставной Android-медиаклиент.

use super::*;
use crate::{AndroidWorkspaceCallMedia, WorkspaceCallError, WorkspaceCallStatus};
use std::sync::atomic::AtomicUsize;

pub(super) const MEET: &str = "00000000-0000-0000-0000-000000000075";
const OTHER: &str = "00000000-0000-0000-0000-000000000076";
const MEETS: &str = "/api/workspace/v1/calls/meets/";
const RTC: &str = "wss://127.0.0.1:9";
const TOKEN: &str = "fixture-only-livekit-token";
const ETAG: &str = "\"00000000-0000-0000-0000-000000000077\"";

/// Считает принятые HTTP команды и запоминает устройство текущего входа.
#[derive(Default)]
pub(super) struct Fixture {
    creates: AtomicUsize,          // POST создания одной логической попытки.
    joins: AtomicUsize,            // Принятые входы в комнату.
    leaves: AtomicUsize,           // Условные выходы с корректной версией.
    ended: AtomicBool,             // Встреча завершена и возвращается 404.
    device: Mutex<Option<String>>, // Устройство, с которым должен прийти leave.
}

impl Fixture {
    /// Отвечает на команды Calls, отвергая чужого пользователя и UUID другой темы.
    pub(super) fn respond(
        &self,
        method: &str,
        path: &str,
        query: &str,
        user: &str,
        if_match: &str,
        payload: &Value,
    ) -> Option<String> {
        let suffix = path.strip_prefix(MEETS)?;
        let card = |id, topic| {
            json!({"uuid":id,"topic_uuid":topic,"project_id":PROJECT,
            "created_at":"2026-10-14T12:00:00Z","updated_at":"2026-10-14T12:00:00Z"})
        };
        let (status, data, etag) = if user != A {
            ("403 Forbidden", Value::Null, "")
        } else {
            match (method, suffix) {
                ("GET", "") => {
                    let rows = if query == format!("topic_uuid={TOPIC}")
                        && !self.ended.load(Ordering::SeqCst)
                    {
                        vec![card(MEET, TOPIC)]
                    } else {
                        Vec::new()
                    };
                    ("200 OK", json!(rows), "")
                }
                ("GET", MEET) if !self.ended.load(Ordering::SeqCst) => {
                    ("200 OK", card(MEET, TOPIC), "")
                }
                ("GET", OTHER) if self.creates.load(Ordering::SeqCst) != 0 => {
                    ("200 OK", card(OTHER, TOPIC), "")
                }
                ("POST", "") => {
                    assert_eq!(payload, &json!({"uuid":OTHER,"topic_uuid":TOPIC}));
                    self.creates.fetch_add(1, Ordering::SeqCst);
                    ("503 Service Unavailable", Value::Null, "")
                }
                ("POST", suffix) if suffix == format!("{MEET}/actions/join/invoke") => {
                    self.joins.fetch_add(1, Ordering::SeqCst);
                    let device = payload["device_uuid"].as_str().unwrap();
                    assert!(device.parse::<uuid::Uuid>().is_ok());
                    *self.device.lock().unwrap() = Some(device.into());
                    ("200 OK", json!({"rtc_url":RTC,"access_token":TOKEN}), ETAG)
                }
                ("POST", suffix) if suffix == format!("{MEET}/actions/leave/invoke") => {
                    assert_eq!(if_match, ETAG);
                    assert_eq!(
                        payload["device_uuid"].as_str(),
                        self.device.lock().unwrap().take().as_deref()
                    );
                    self.leaves.fetch_add(1, Ordering::SeqCst);
                    ("204 No Content", Value::Null, "")
                }
                _ => ("404 Not Found", Value::Null, ""),
            }
        };
        let etag = if etag.is_empty() {
            String::new()
        } else {
            format!("ETag: {etag}\r\n")
        };
        let body = if status.starts_with("204") {
            String::new()
        } else {
            data.to_string()
        };
        Some(format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{etag}\r\n{body}",
            body.len()
        ))
    }
}

/// Подтверждает передачу секрета только адаптеру, без реальной комнаты.
#[derive(Default)]
struct Media {
    connects: AtomicUsize,    // Количество подключений локального адаптера.
    disconnects: AtomicUsize, // Количество освобождений адаптера.
}

#[async_trait::async_trait]
impl AndroidWorkspaceCallMedia for Media {
    /// Проверяет локальные реквизиты и подтверждает открытие тестовой комнаты.
    async fn connect(&self, endpoint: String, token: String) -> Result<(), WorkspaceCallError> {
        assert!(endpoint.starts_with(RTC));
        assert!(token == TOKEN);
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Учитывает ровно одно освобождение тестовой комнаты.
    async fn disconnect(&self) -> Result<(), WorkspaceCallError> {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Проверяет карточку, команды точной темы, повтор создания и отмену принятого HTTP-входа.
#[tokio::test]
async fn workspace_call_scope_join_and_cancellation_use_the_same_confirmed_grant() {
    let remote = Arc::new(FixtureReviewState {
        calls: Some(Fixture::default()),
        ..Default::default()
    });
    let delays = FixtureDelays::default();
    let (origin, server, _) = serve_sections_with_state(delays.clone(), remote.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let b = sign_in(&profile, &origin, "bob", None).await;
    let conversation = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let snapshot = conversation.next().await.unwrap().unwrap();
    assert!(snapshot.calls_available);
    assert!(
        snapshot
            .rows
            .iter()
            .any(|row| row.call_id.as_deref() == Some(MEET))
    );
    assert_eq!(
        conversation.list_workspace_calls().await.unwrap()[0].id,
        MEET
    );
    assert_eq!(
        conversation
            .get_workspace_call(MEET.into())
            .await
            .unwrap()
            .unwrap()
            .topic_id,
        TOPIC
    );
    assert_eq!(
        conversation.check_workspace_call(MEET.into()).await,
        Ok(WorkspaceCallStatus::Active)
    );
    assert!(matches!(
        conversation.create_workspace_call(OTHER.into()).await,
        Err(WorkspaceCallError::Unavailable)
    ));
    assert_eq!(
        conversation
            .create_workspace_call(OTHER.into())
            .await
            .unwrap()
            .id,
        OTHER
    );
    let calls = remote.calls.as_ref().unwrap();
    assert_eq!(calls.creates.load(Ordering::SeqCst), 1);
    let wrong = profile
        .open_chat_conversation(b.owner, b.generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    assert!(matches!(
        wrong.get_workspace_call(MEET.into()).await,
        Err(WorkspaceCallError::Denied)
    ));
    let wrong = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            ALT_CHAT.into(),
            Some(ALT_TOPIC.into()),
        )
        .await
        .unwrap();
    assert!(
        wrong
            .get_workspace_call(MEET.into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(wrong.check_workspace_call(MEET.into()).await.is_err());

    let media = Arc::<Media>::default();
    let call = conversation
        .join_workspace_call(MEET.into(), media.clone())
        .await
        .unwrap();
    assert!(matches!(
        conversation
            .join_workspace_call(MEET.into(), media.clone())
            .await,
        Err(WorkspaceCallError::Busy)
    ));
    call.leave().await.unwrap();
    call.leave().await.unwrap();
    assert_eq!(media.connects.load(Ordering::SeqCst), 1);
    assert_eq!(media.disconnects.load(Ordering::SeqCst), 1);
    assert_eq!(calls.leaves.load(Ordering::SeqCst), 1);

    let (arrived, release) =
        delay_fixture_request(&delays, format!("{MEETS}{MEET}/actions/join/invoke"));
    let worker = {
        let conversation = conversation.clone();
        let media = media.clone();
        tokio::spawn(async move { conversation.join_workspace_call(MEET.into(), media).await })
    };
    timeout(Duration::from_secs(5), arrived)
        .await
        .unwrap()
        .unwrap();
    worker.abort();
    assert!(worker.await.is_err());
    assert!(matches!(
        conversation
            .join_workspace_call(MEET.into(), media.clone())
            .await,
        Err(WorkspaceCallError::Busy)
    ));
    release.send(()).unwrap();
    let services = profile.services().unwrap();
    let slot = timeout(Duration::from_secs(5), services.call_slot.acquire())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(calls.leaves.load(Ordering::SeqCst), 2);
    assert_eq!(media.connects.load(Ordering::SeqCst), 1);
    drop(slot);

    let call = conversation
        .join_workspace_call(MEET.into(), media.clone())
        .await
        .unwrap();
    calls.ended.store(true, Ordering::SeqCst);
    assert_eq!(
        conversation.check_workspace_call(MEET.into()).await,
        Ok(WorkspaceCallStatus::Ended)
    );
    profile.logout(a.owner, a.generation).await.unwrap();
    let _ = timeout(Duration::from_secs(5), call.await_ended())
        .await
        .unwrap();
    assert_eq!(media.disconnects.load(Ordering::SeqCst), 2);
    assert_eq!(calls.leaves.load(Ordering::SeqCst), 3);
    profile.shutdown().await.unwrap();
    server.abort();
}
