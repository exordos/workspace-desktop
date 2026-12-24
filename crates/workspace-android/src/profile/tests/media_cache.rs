//! Проверяет очистку Android-кэша с двумя действующими входами и сохранённым состоянием.

use super::*;
use crate::{AttachmentStagingKind, sections::SectionReadError};

/// Проверяет отзыв ровно одной копии, сохранение черновика, очереди и документа вне кэша.
#[tokio::test]
async fn clearing_profile_media_preserves_drafts_queue_exports_and_other_owner() {
    // Два локальных сервера выдают один UUID файла. Профиль хранит копии разных входов отдельно.
    let (first_origin, first_server, _) = serve_sections().await;
    let (second_origin, second_server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let exports = tempfile::tempdir().unwrap();
    let saved_document = exports.path().join("exported-user-document.bin");
    std::fs::write(&saved_document, b"saved document").unwrap();

    let profile = open_fixture(directory.path(), Arc::new(TestSecrets::default()));
    profile.restore().await.unwrap();
    let first = sign_in(&profile, &first_origin, "alice", Some("123456".into())).await;
    let second = sign_in(&profile, &second_origin, "alice", Some("123456".into())).await;
    assert_ne!(first.owner.account_id, second.owner.account_id);

    let chat = profile
        .open_chat_conversation(
            first.owner.clone(),
            first.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let other_chat = profile
        .open_chat_conversation(
            second.owner.clone(),
            second.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    chat.next().await.unwrap().unwrap();
    other_chat.next().await.unwrap().unwrap();

    let queued = chat.send_text("Сохраняем очередь".into()).await.unwrap();
    let draft = chat
        .save_text_draft("Сохраняем черновик".into(), None)
        .await
        .unwrap();
    let staged = profile
        .create_attachment_staging(
            first.owner.clone(),
            first.generation,
            "local.bin".into(),
            None,
            AttachmentStagingKind::Chat,
        )
        .unwrap();
    staged.append_chunk(b"part one".to_vec()).unwrap();

    let reader = chat
        .open_attachment(MEDIA_MESSAGE.into(), MEDIA_FILE.into())
        .await
        .unwrap();
    let other_reader = other_chat
        .open_attachment(MEDIA_MESSAGE.into(), MEDIA_FILE.into())
        .await
        .unwrap();
    for session in [&first, &second] {
        let estimate = profile
            .estimate_profile_media_cache(session.owner.clone(), session.generation)
            .await
            .unwrap();
        assert_eq!(estimate.selected_bytes, 5);
    }
    assert_eq!(
        profile
            .estimate_profile_media_cache(first.owner.clone(), first.generation + 1)
            .await,
        Err(SectionReadError::StaleSession),
    );

    let result = profile
        .clear_profile_media_cache(first.owner.clone(), first.generation)
        .await
        .unwrap();
    assert_eq!(result.freed_bytes + result.pending_bytes, 5);
    assert!(reader.read_chunk(8).is_err());
    assert_eq!(other_reader.read_chunk(8).unwrap(), b"hello");
    assert_eq!(
        profile
            .estimate_profile_media_cache(first.owner.clone(), first.generation)
            .await
            .unwrap()
            .selected_bytes,
        0
    );
    assert_eq!(
        profile
            .estimate_profile_media_cache(second.owner.clone(), second.generation)
            .await
            .unwrap()
            .selected_bytes,
        5
    );

    assert_eq!(chat.load_text_draft().await.unwrap(), Some(draft));
    assert_eq!(std::fs::read(saved_document).unwrap(), b"saved document");
    staged.append_chunk(b"part two".to_vec()).unwrap();

    let reopened = profile
        .open_chat_conversation(
            first.owner.clone(),
            first.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let snapshot = reopened.next().await.unwrap().unwrap();
    assert!(snapshot.rows.iter().any(|row| row.id == queued));

    staged.stop();
    reader.stop();
    other_reader.stop();
    reopened.stop();
    chat.stop();
    other_chat.stop();
    profile.shutdown().await.unwrap();
    first_server.abort();
    second_server.abort();
}
