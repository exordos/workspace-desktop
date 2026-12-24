//! Проверяет HTML, CID, неизменную область письма и отмену Android-маршрута по локальному HTTPS.

use super::*;
use crate::attachments::AttachmentError;

pub(super) const MESSAGE: &str = "00000000-0000-0000-0000-000000000031";
pub(super) const RASTER: &str = "00000000-0000-0000-0000-000000000032";

/// Управляет искусственной редакцией письма и границами допустимого CID.
#[derive(Default)]
pub(super) struct Fixture {
    changed: AtomicBool,   // HTML больше не соответствует открытой редакции.
    bad_mime: AtomicBool,  // Метаданные CID содержат неподдерживаемый MIME.
    bad_bytes: AtomicBool, // Оригинал проходит проверку хеша с другой сигнатурой.
    oversize: AtomicBool,  // Метаданные превышают предел оригинала.
}

impl Fixture {
    /// Письмо с одним допустимым CID, внешним изображением и ссылкой на чужой файл.
    pub(super) fn message(&self) -> Value {
        let markup = |title| {
            format!(
                r#"<p>{title}</p><a href="https://outside.invalid/href">текст ссылки</a>
        <img src="https://outside.invalid/image"><img src="cid:logo"><img src="cid:foreign">"#
            )
        };
        json!({
            "uuid": MESSAGE, "folder_uuid": FOLDER, "external_account_uuid": MAILBOX,
            "project_id": PROJECT,"created_at":"2026-10-14T12:00:00Z",
            "from_address":"sender@example.test", "to_addresses":[], "cc_addresses":[], "bcc_addresses":[],
            "subject":"CID", "read":false, "starred":false, "draft":false, "delivery_status":"received",
            "attachment_urns":[format!("urn:file:{RASTER}")],
            "payload":{
                "kind":"multipart",
                "parts":[{"kind":"html","content":markup(if self.changed.load(Ordering::SeqCst) {"Изменено"} else {"Письмо"})}],
                "inline_images":{"logo":format!("urn:file:{RASTER}"),"foreign":format!("urn:file:{MEDIA_FILE}")}
            }
        })
    }

    /// Подставляет корректную или отличную от MIME сигнатуру при действительном хеше.
    pub(super) fn raster_bytes(&self) -> &'static str {
        if self.bad_bytes.load(Ordering::SeqCst) {
            "wrong fixture"
        } else {
            "GIF89aFixture"
        }
    }

    /// Возвращает метаданные файла с хешем соответствующего ответа фикстуры.
    pub(super) fn raster_metadata(&self) -> Value {
        let mime = if self.bad_mime.load(Ordering::SeqCst) {
            "image/svg+xml"
        } else {
            "image/gif"
        };
        let hash = if self.bad_bytes.load(Ordering::SeqCst) {
            "a40d856f7bd138b40fc924da7f59edc8edb9e4a749994ca49a4a5e5f7a32602d"
        } else {
            "766d7285e7f674d243a2d443ca34c252b356c0e412c5eb2a3ca8487eba17eff8"
        };
        let size = if self.oversize.load(Ordering::SeqCst) {
            5 * 1024 * 1024 + 1
        } else {
            13
        };
        json!({
            "uuid":RASTER, "project_id":PROJECT, "user_uuid":A, "stream_uuid":null,
            "name":"logo.gif", "content_type":mime, "size_bytes":size,"hash":hash,
        })
    }
}

/// Читает настоящий CID и отвергает постороннее, другое письмо и изменившуюся редакцию.
#[tokio::test]
async fn inline_raster_requires_the_exact_safe_document_and_original() {
    let review = Arc::<FixtureReviewState>::default();
    let (origin, server, requests) =
        serve_sections_with_state(FixtureDelays::default(), review.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let wrong_folder = profile
        .mail_message_attachment_route(a.owner.clone(), a.generation, DRAFTS.into(), MESSAGE.into())
        .unwrap();
    assert!(matches!(
        wrong_folder.load_rich_document().await,
        Err(AttachmentError::NotFound)
    ));
    let route = profile
        .mail_message_attachment_route(a.owner.clone(), a.generation, FOLDER.into(), MESSAGE.into())
        .unwrap();
    let document = route.load_rich_document().await.unwrap().unwrap();
    let html = document.safe_html().unwrap();
    assert!(html.contains("текст ссылки"));
    assert!(!html.contains("outside.invalid"));
    assert!(!html.contains("urn:file:"));
    assert_eq!(document.inline_image_indexes().unwrap(), vec![1]);
    for index in [0, 2] {
        assert!(matches!(
            document.load_inline_raster(index).await,
            Err(AttachmentError::NotFound)
        ));
    }
    assert!(requests.lock().unwrap().is_empty());
    review.rich.bad_mime.store(true, Ordering::SeqCst);
    assert!(matches!(
        document.load_inline_raster(1).await,
        Err(AttachmentError::InvalidInput)
    ));
    assert!(requests.lock().unwrap().is_empty());
    review.rich.bad_mime.store(false, Ordering::SeqCst);
    review.rich.oversize.store(true, Ordering::SeqCst);
    assert!(matches!(
        document.load_inline_raster(1).await,
        Err(AttachmentError::InvalidInput)
    ));
    assert!(requests.lock().unwrap().is_empty());
    review.rich.oversize.store(false, Ordering::SeqCst);
    review.rich.bad_bytes.store(true, Ordering::SeqCst);
    assert!(matches!(
        document.load_inline_raster(1).await,
        Err(AttachmentError::InvalidInput)
    ));
    review.rich.bad_bytes.store(false, Ordering::SeqCst);
    let raster = document.load_inline_raster(1).await.unwrap();
    assert_eq!(raster.content_type, "image/gif");
    assert_eq!(raster.bytes, b"GIF89aFixture");
    review.rich.changed.store(true, Ordering::SeqCst);
    assert!(matches!(
        document.load_inline_raster(1).await,
        Err(AttachmentError::Denied)
    ));
    assert_eq!(
        requests.lock().unwrap().as_slice(),
        [("inline".into(), A.into()), ("inline".into(), A.into())]
    );
    let waiting = document.clone();
    let invalidated = tokio::spawn(async move { waiting.await_invalidated().await });
    let revision = route.rich_revision().unwrap();
    profile.services().unwrap().mail_attachment_routes.changed(
        &a.owner.into(),
        SessionGeneration(a.generation),
        workspace_core::mail::MailResource::Message,
        MESSAGE.parse().unwrap(),
    );
    timeout(Duration::from_secs(5), invalidated)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        document.safe_html(),
        Err(AttachmentError::StaleSession)
    ));
    assert!(matches!(
        document.load_inline_raster(1).await,
        Err(AttachmentError::StaleSession)
    ));
    assert_ne!(route.rich_revision().unwrap(), revision);
    assert!(
        route
            .load_rich_document()
            .await
            .unwrap()
            .unwrap()
            .safe_html()
            .unwrap()
            .contains("Изменено")
    );
    route.stop();
    assert_eq!(route.rich_revision(), None);
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Закрытие карточки прерывает загрузку CID и освобождает общий лимит скачивания.
#[tokio::test]
async fn closing_rich_route_cancels_the_download_and_releases_budget() {
    let delays = FixtureDelays::default();
    let (origin, server, _) = serve_sections_with_state(delays.clone(), Arc::default()).await;
    let directory = tempfile::tempdir().unwrap();
    let profile = open_fixture(directory.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let route = profile
        .mail_message_attachment_route(a.owner, a.generation, FOLDER.into(), MESSAGE.into())
        .unwrap();
    let document = route.load_rich_document().await.unwrap().unwrap();
    let services = profile.services().unwrap();
    let available = services.mail_downloads.available_permits();
    let (arrived, release) = delay_fixture_request(
        &delays,
        format!("/api/workspace/v1/messenger/files/{RASTER}/actions/download"),
    );
    let worker = tokio::spawn(async move { document.load_inline_raster(1).await });
    timeout(Duration::from_secs(5), arrived)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(services.mail_downloads.available_permits(), available - 1);
    route.stop();
    assert!(matches!(
        timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap(),
        Err(AttachmentError::StaleSession)
    ));
    assert_eq!(services.mail_downloads.available_permits(), available);
    let _ = release.send(());
    profile.shutdown().await.unwrap();
    server.abort();
}
