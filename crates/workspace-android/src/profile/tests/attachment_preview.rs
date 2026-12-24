//! Проверяет отзываемое превью и создание папки только на локальном HTTPS.

use super::*;
use crate::attachments::AttachmentError;
use std::sync::atomic::AtomicUsize;
use workspace_core::mail::{MailChange, MailChangeKind, MailResource};

const CUSTOM: &str = "00000000-0000-0000-0000-000000000075";

/// Меняет ответы только локальной почтовой фикстуры.
#[derive(Default)]
pub(super) struct Fixture {
    created: AtomicUsize,  // POST создания и подтверждение после 503.
    oversized: AtomicBool, // Метаданные выше лимита предпросмотра.
}

impl Fixture {
    /// Выполняет только разрешённые сценарием запросы для тестового аккаунта A.
    pub(super) fn respond(
        &self,
        method: &str,
        path: &str,
        user: &str,
        payload: &Value,
    ) -> Option<(&'static str, Value)> {
        if user != A {
            return None;
        }
        let folders = "/api/workspace/v1/mail/folders/";
        let folder = |id, kind, name| json!({"uuid":id,"project_id":PROJECT,"external_account_uuid":MAILBOX,"kind":kind,"name":name,"unread_count":0});
        Some(match (method, path) {
            ("GET", path) if path == format!("/api/workspace/v1/messenger/files/{MEDIA_FILE}") => (
                "200 OK",
                json!({
                    "uuid":MEDIA_FILE, "project_id":PROJECT,"user_uuid":A,"name":"fixture.txt",
                    "content_type":"text/plain","size_bytes":if self.oversized.load(Ordering::SeqCst) {262_145} else {5},
                    "hash":FILE_HASH
                }),
            ),
            ("GET", path) if path == format!("{folders}{CUSTOM}") => {
                if self.created.load(Ordering::SeqCst) == 0 {
                    ("404 Not Found", Value::Null)
                } else {
                    ("200 OK", folder(CUSTOM, "custom", "Отчёты"))
                }
            }
            ("POST", path) if path == folders => {
                assert_eq!(
                    payload,
                    &json!({"uuid":CUSTOM,"external_account_uuid":MAILBOX,"kind":"custom","name":"Отчёты"})
                );
                self.created.fetch_add(1, Ordering::SeqCst);
                ("503 Service Unavailable", Value::Null)
            }
            _ => return None,
        })
    }
}

/// Проверяет лимиты, освобождение оригинала, отзыв после изменения письма и устойчивый UUID папки.
#[tokio::test]
async fn preview_releases_bytes_and_follows_core_revocation_and_mail_mutations() {
    let remote = Arc::new(FixtureReviewState {
        preview: Some(Fixture::default()),
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    let profile = open_fixture(folder.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let chat = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let preview = chat
        .open_attachment_preview(MEDIA_MESSAGE.into(), MEDIA_FILE.into())
        .await
        .unwrap();
    assert_eq!(
        preview.info().unwrap().content_type.as_deref(),
        Some("text/plain")
    );
    assert_eq!(preview.read_chunk(8).unwrap(), b"hello");
    preview.release_bytes();
    assert!(matches!(
        preview.read_chunk(8),
        Err(AttachmentError::Canceled)
    ));
    assert_eq!(preview.info().unwrap().name, "fixture.txt");
    let waiting = preview.clone();
    let invalidated = tokio::spawn(async move { waiting.await_invalidated().await });
    profile
        .clear_profile_media_cache(a.owner.clone(), a.generation)
        .await
        .unwrap();
    timeout(Duration::from_secs(5), invalidated)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(preview.info(), Err(AttachmentError::StaleSession)));

    let route = profile
        .mail_message_attachment_route(a.owner.clone(), a.generation, FOLDER.into(), MESSAGE.into())
        .unwrap();
    let urn = format!("urn:file:{MEDIA_FILE}");
    let state = remote.preview.as_ref().unwrap();
    state.oversized.store(true, Ordering::SeqCst);
    assert!(matches!(
        route.open_attachment_preview(urn.clone()).await,
        Err(AttachmentError::TooLarge)
    ));
    state.oversized.store(false, Ordering::SeqCst);
    let budget = profile.services().unwrap().mail_downloads.clone();
    let available = budget.available_permits();
    let mail = route.open_attachment_preview(urn).await.unwrap();
    assert_eq!(budget.available_permits(), available - 1);
    assert_eq!(mail.read_chunk(8).unwrap(), b"hello");
    mail.release_bytes();
    assert_eq!(budget.available_permits(), available);
    let waiting = mail.clone();
    let invalidated = tokio::spawn(async move { waiting.await_invalidated().await });
    let message = MESSAGE.parse().unwrap();
    profile
        .services()
        .unwrap()
        .sync
        .apply(
            &a.owner.clone().into(),
            SessionGeneration(a.generation),
            SOURCE_ID,
            Event::MailChanged {
                cursor: Cursor {
                    epoch_generation: "fixture".into(),
                    epoch_version: 1,
                },
                change: MailChange {
                    resource: MailResource::Message,
                    id: message,
                    kind: MailChangeKind::Updated,
                    folder_id: Some(FOLDER.parse().unwrap()),
                    mailbox_id: Some(MAILBOX.parse().unwrap()),
                },
            },
        )
        .unwrap();
    timeout(Duration::from_secs(5), invalidated)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(mail.info(), Err(AttachmentError::StaleSession)));

    for _ in 0..2 {
        let created = profile
            .create_mail_folder(
                a.owner.clone(),
                a.generation,
                CUSTOM.into(),
                Some(MAILBOX.into()),
                "Отчёты".into(),
            )
            .await
            .unwrap();
        assert_eq!(created.id, CUSTOM);
        assert_eq!(created.mailbox_id.as_deref(), Some(MAILBOX));
    }
    assert_eq!(state.created.load(Ordering::SeqCst), 1);
    profile.shutdown().await.unwrap();
    server.abort();
}
