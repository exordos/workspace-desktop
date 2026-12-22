//! Проверяет загрузку локальной копии и передачу квитанции очереди через локальный HTTPS.

use std::{
    fs::{DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use super::*;

const FILE: &str = "00000000-0000-0000-0000-00000000000e";
const BYTES: &[u8] = b"abc";
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// Приватная временная копия того же вида, что создаёт Swift.
struct Fixture {
    directory: PathBuf, // Каталог одного файла, удаляется после теста.
}

impl Fixture {
    /// Создаёт приватный каталог с другим именем для каждого параллельного теста.
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tag = u64::from(std::process::id()) * 64 + NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("workspace-attachment.{tag:08x}"));
        DirBuilder::new().mode(0o700).create(&directory).unwrap();
        Self { directory }
    }

    /// Возвращает путь к копии, который получает мост.
    fn payload(&self) -> PathBuf {
        self.directory.join("payload")
    }

    /// Создаёт обычный приватный файл с указанным содержимым.
    fn write(&self, bytes: &[u8]) {
        OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(self.payload())
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    /// Передаёт метаданные одного выбранного текстового файла через штатный мост.
    fn upload(
        &self,
        history: &MobileHistorySubscription,
        length: u64,
    ) -> Result<Arc<MobileAttachmentUpload>, MobileAttachmentError> {
        history.start_attachment_upload(
            self.payload().to_str().unwrap().into(),
            "файл.txt".into(),
            "text/plain".into(),
            length,
            None,
        )
    }
}

impl Drop for Fixture {
    /// Убирает только изолированный каталог проверки.
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

/// Открывает личную историю до опубликованного разрешения обычного композера.
async fn ready(
    api: &Api,
    mobile: &MobileAuth,
    owner: &CoreOwnerContext,
    generation: u64,
    user: &str,
) -> Arc<MobileHistorySubscription> {
    let history = mobile
        .open_direct_history(owner.clone().into(), generation, CHAT.into())
        .unwrap();
    api.allow(user).await;
    let latest = api.request(user, "/messages/", None).await;
    let baseline = message(LAST, "03", user, BORIS, "доступная запись");
    Api::reply(latest, "200 OK", None, &format!("[{baseline}]")).await;
    api.allow_target(user, TOPIC, "native").await;
    composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    history
}

/// Ждёт конечное состояние загрузки, пропуская промежуточный прогресс.
async fn terminal(upload: &MobileAttachmentUpload) -> MobileAttachmentUploadSnapshot {
    loop {
        let state = step("снимок загрузки", upload.next()).await.unwrap();
        if state.status != MobileAttachmentUploadStatus::Uploading {
            return state;
        }
    }
}

/// Принимает POST после проверки точной темы и открытого формата.
async fn receive_upload(api: &Api) -> Socket {
    api.allow_target(ALICE, TOPIC, "native").await;
    let topic = api
        .request(ALICE, &format!("/stream_topics/{TOPIC}"), None)
        .await;
    let body = format!(
        r#"{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"project","user_uuid":"{ALICE}","notification_mode":"default","is_done":false}}"#
    );
    Api::reply(topic, "200 OK", None, &body).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    api.request(ALICE, "/files/", None).await
}

/// Возвращает сверяемую квитанцию на точную подготовленную загрузку.
async fn confirm_upload(api: &Api) {
    let upload = receive_upload(api).await;
    let body = format!(
        r#"{{"uuid":"{FILE}","stream_uuid":"{CHAT}","user_uuid":"{ALICE}","name":"файл.txt","content_type":"text/plain","size_bytes":3,"hash":"{HASH}"}}"#
    );
    Api::reply(upload, "201 Created", None, &body).await;
}

/// Проверяет отклонение ссылок и реальный предел после подстановки метаданных Swift.
#[tokio::test]
async fn rejects_oversize_and_symlink_before_network() {
    let (api, auth, mobile) = Api::profile().await;
    let alice = sign_in(&auth, ALICE);
    let history = ready(&api, &mobile, &alice, generation(&auth, &alice), ALICE).await;
    let fixture = Fixture::new();
    assert_eq!(
        fixture
            .upload(&history, mobile_attachment_max_bytes() + 1)
            .err(),
        Some(MobileAttachmentError::TooLarge)
    );
    let target = Fixture::new();
    target.write(BYTES);
    symlink(target.payload(), fixture.payload()).unwrap();
    let upload = fixture.upload(&history, 3).unwrap();
    let result = terminal(&upload).await;
    assert_eq!(result.failure, Some(MobileAttachmentError::InvalidFile));

    let actual = Fixture::new();
    OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(actual.payload())
        .unwrap()
        .set_len(mobile_attachment_max_bytes() + 1)
        .unwrap();
    let upload = actual.upload(&history, 3).unwrap();
    let result = terminal(&upload).await;
    assert_eq!(result.failure, Some(MobileAttachmentError::TooLarge));
}

/// Проверяет владение квитанцией, повтор записи очереди и сохранение файла после принятия.
#[tokio::test]
async fn attachment_receipt_stays_with_draft_until_queue_accepts() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = ready(&api, &mobile, &alice, current, ALICE).await;
    let borrowed = ready(&api, &mobile, &alice, current, ALICE).await;
    let fixture = Fixture::new();
    fixture.write(BYTES);
    let upload = fixture.upload(&history, 3).unwrap();
    confirm_upload(&api).await;
    let progress = terminal(&upload).await;
    assert_eq!(progress.status, MobileAttachmentUploadStatus::Ready);
    assert_eq!(progress.loaded_bytes, BYTES.len() as u64);
    assert_eq!(
        borrowed
            .send_attachment(upload.clone(), String::new())
            .await,
        Err(MobileHistoryError::ConversationUnavailable),
    );
    let (too_long, ()) = tokio::join!(
        history.send_attachment(upload.clone(), "a".repeat(100_000)),
        api.allow_target(ALICE, TOPIC, "native"),
    );
    assert_eq!(too_long, Err(MobileHistoryError::InvalidMessage));
    assert!(
        sync.outbox(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .is_empty()
    );

    let (queued, ()) = tokio::join!(
        history.send_attachment(upload.clone(), String::new()),
        api.allow_target(ALICE, TOPIC, "native"),
    );
    upload.cancel();
    let queue = sync
        .outbox(&alice, SessionGeneration(current), history.address.scope)
        .unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].snapshot.public_id.to_string(), queued.unwrap());
    let markdown = queue[0].snapshot.body.markdown().unwrap();
    let references = workspace_core::messenger::references::media_references(markdown);
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].file_id.to_string(), FILE);
    assert_eq!(references[0].label, "файл.txt");
    assert!(
        timeout(Duration::from_millis(100), api.listener.accept())
            .await
            .is_err()
    );
}

/// Сохраняет полученные от платформы размеры в ссылке, которую приняла очередь.
#[tokio::test]
async fn attachment_dimensions_reach_queued_media_reference() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = ready(&api, &mobile, &alice, current, ALICE).await;
    let fixture = Fixture::new();
    fixture.write(BYTES);
    let upload = history
        .start_attachment_upload(
            fixture.payload().to_str().unwrap().into(),
            "portrait.mov".into(),
            "video/quicktime".into(),
            BYTES.len() as u64,
            Some(MobileAttachmentDimensions {
                width: 828,
                height: 1792,
            }),
        )
        .unwrap();

    let response = receive_upload(&api).await;
    let receipt = format!(
        r#"{{"uuid":"{FILE}","stream_uuid":"{CHAT}","user_uuid":"{ALICE}","name":"portrait.mov","content_type":"video/quicktime","size_bytes":3,"hash":"{HASH}"}}"#
    );
    Api::reply(response, "201 Created", None, &receipt).await;
    assert_eq!(
        terminal(&upload).await.status,
        MobileAttachmentUploadStatus::Ready
    );
    let (queued, ()) = tokio::join!(
        history.send_attachment(upload.clone(), String::new()),
        api.allow_target(ALICE, TOPIC, "native"),
    );
    assert!(queued.is_ok());
    let queue = sync
        .outbox(&alice, SessionGeneration(current), history.address.scope)
        .unwrap();
    let markdown = queue[0].snapshot.body.markdown().unwrap();
    let references = workspace_core::messenger::references::media_references(markdown);
    assert_eq!(references.len(), 1);
    assert_eq!(
        references[0]
            .metadata
            .width
            .zip(references[0].metadata.height),
        Some((828, 1792))
    );
}

/// Два файла остаются в черновике после ошибки и попадают в одну запись при повторе.
#[tokio::test]
async fn attachment_group_queues_once_after_failed_attempt() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = ready(&api, &mobile, &alice, current, ALICE).await;
    let first = Fixture::new();
    let second = Fixture::new();
    first.write(BYTES);
    second.write(BYTES);
    let a = first.upload(&history, 3).unwrap();
    confirm_upload(&api).await;
    assert_eq!(
        terminal(&a).await.status,
        MobileAttachmentUploadStatus::Ready
    );
    let b = second.upload(&history, 3).unwrap();
    let request = receive_upload(&api).await;
    let second_file = "00000000-0000-0000-0000-00000000000f";
    let body = format!(
        r#"{{"uuid":"{second_file}","stream_uuid":"{CHAT}","user_uuid":"{ALICE}","name":"файл.txt","content_type":"text/plain","size_bytes":3,"hash":"{HASH}"}}"#
    );
    Api::reply(request, "201 Created", None, &body).await;
    assert_eq!(
        terminal(&b).await.status,
        MobileAttachmentUploadStatus::Ready
    );
    let (rejected, ()) = tokio::join!(
        history.send_attachments_draft(vec![a.clone(), b.clone()], "a".repeat(100_000), None, None),
        api.allow_target(ALICE, TOPIC, "native")
    );
    assert_eq!(rejected, Err(MobileHistoryError::InvalidMessage));
    assert!(
        sync.outbox(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .is_empty()
    );
    let (queued, ()) = tokio::join!(
        history.send_attachments_draft(vec![a.clone(), b.clone()], "текст".into(), None, None),
        api.allow_target(ALICE, TOPIC, "native")
    );
    let queue = sync
        .outbox(&alice, SessionGeneration(current), history.address.scope)
        .unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].snapshot.public_id.to_string(), queued.unwrap());
    let markdown = queue[0].snapshot.body.markdown().unwrap();
    let references = workspace_core::messenger::references::media_references(markdown);
    assert_eq!(references.len(), 2);
    assert_eq!(references[0].file_id.to_string(), FILE);
    assert_eq!(references[1].file_id.to_string(), second_file);
    assert!(markdown.contains("текст"));
}

/// Удаляет сверенную временную квитанцию после отмены и оставляет очередь пустой.
#[tokio::test]
async fn cancel_ready_attachment_discards_only_known_receipt() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = ready(&api, &mobile, &alice, current, ALICE).await;
    let fixture = Fixture::new();
    fixture.write(BYTES);
    let upload = fixture.upload(&history, 3).unwrap();
    confirm_upload(&api).await;
    assert_eq!(
        terminal(&upload).await.status,
        MobileAttachmentUploadStatus::Ready
    );
    upload.cancel();
    let deletion = api.request(ALICE, &format!("/files/{FILE}"), None).await;
    Api::reply(deletion, "200 OK", None, "null").await;
    assert!(
        sync.outbox(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .is_empty()
    );
}

/// Отмена HTTPS без квитанции оставляет очередь пустой и не повторяет POST.
#[tokio::test]
async fn cancel_during_transfer_has_no_receipt_to_discard() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = ready(&api, &mobile, &alice, current, ALICE).await;
    let fixture = Fixture::new();
    fixture.write(BYTES);
    let upload = fixture.upload(&history, 3).unwrap();
    let pending = receive_upload(&api).await;
    upload.cancel();
    assert_eq!(
        terminal(&upload).await.status,
        MobileAttachmentUploadStatus::Canceled
    );
    assert!(upload.next().await.is_none());
    drop(pending);
    assert_eq!(
        sync.outbox(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .len(),
        0
    );
    assert!(
        timeout(Duration::from_millis(100), api.listener.accept())
            .await
            .is_err()
    );
}
