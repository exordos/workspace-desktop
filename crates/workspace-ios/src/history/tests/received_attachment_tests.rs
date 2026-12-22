//! Проверяет допуск к вложению, HTTPS-запрос Core, предел размера и отзыв приватного файла.

use super::*;

const FILE: &str = "00000000-0000-0000-0000-000000000501";
const HUGE_FILE: &str = "00000000-0000-0000-0000-000000000502";

/// Отдаёт текстовый файл без использования имени из сетевого ответа для пути.
async fn file_response(mut socket: Socket, claimed_size: u64, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=external-name.txt\r\nConnection: close\r\nContent-Length: {claimed_size}\r\n\r\n{body}"
    );
    step(
        "ответ тестового HTTPS API для файла",
        socket.write_all(response.as_bytes()),
    )
    .await
    .unwrap();
}

/// Сверяет точные UUID, авторизованное чтение, повторное открытие и удаление копии при выходе.
#[tokio::test]
async fn received_attachment_preview_matches_window_and_cleans_up() {
    use MobileReceivedAttachmentError::{TooLarge, Unavailable};

    let cache = tempfile::tempdir().unwrap();
    let (api, auth, mobile, _, _) = Api::profile_with_cache(None, Some(cache.path())).await;
    let alice = sign_in(&auth, ALICE);
    let history = mobile
        .open_direct_history(alice.clone().into(), generation(&auth, &alice), CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let with_files = message(
        LAST,
        "03",
        ALICE,
        BORIS,
        &format!(
            "[Текст](urn:file:{FILE}?name=remote-name.txt) [Большой](urn:file:{HUGE_FILE}) [Ссылка](https://example.test/no-preview) [Повтор](urn:file:{FILE})"
        ),
    );
    let without_files = message(FIRST, "02", ALICE, BORIS, "другая строка");
    Api::reply(
        latest,
        "200 OK",
        None,
        &format!("[{with_files},{without_files}]"),
    )
    .await;
    api.allow_target(ALICE, TOPIC, "native").await;
    let snapshot = composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Ready
    })
    .await;
    assert!(snapshot.rows[0].received_attachments.is_empty());
    assert_eq!(snapshot.rows[1].received_attachments.len(), 2);
    assert_eq!(
        snapshot.rows[1].received_attachments[0].display_name,
        "remote-name.txt"
    );

    for (row, file) in [
        (FIRST, FILE),
        (LAST, FIRST),
        (LAST, "https://example.test/no-preview"),
        (LAST, "/tmp/input"),
    ] {
        assert!(matches!(
            step(
                "отказ в открытии неизвестной ссылки",
                history.open_received_attachment(row.into(), file.into())
            )
            .await,
            Err(Unavailable)
        ));
    }
    let (_, over_limit) = tokio::join!(
        async {
            let request = api
                .request(ALICE, &format!("/files/{HUGE_FILE}/actions/download"), None)
                .await;
            file_response(request, 64 * 1024 * 1024 + 1, "").await;
        },
        step(
            "отказ при превышении лимита",
            history.open_received_attachment(LAST.into(), HUGE_FILE.into())
        ),
    );
    assert!(matches!(over_limit, Err(TooLarge)));

    let body = "тестовое вложение";
    let (_, lease) = tokio::join!(
        async {
            let request = api
                .request(ALICE, &format!("/files/{FILE}/actions/download"), None)
                .await;
            file_response(request, body.len() as u64, body).await;
        },
        step(
            "открытие подтверждённого вложения",
            history.open_received_attachment(LAST.into(), FILE.into())
        ),
    );
    let lease = lease.unwrap();
    let path = std::path::PathBuf::from(lease.file_path().unwrap());
    assert_eq!(path.extension().unwrap(), "txt");
    let file_name = path.file_name().unwrap().to_str().unwrap();
    assert!(file_name.starts_with("workspace-preview-"));
    assert!(!file_name.contains("external-name") && !file_name.contains("remote-name"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);

    lease.close();
    step("закрытие приватной копии", lease.wait_for_revocation()).await;
    assert!(lease.file_path().is_none());
    assert!(!path.exists());

    let cached = step(
        "повторное открытие из проверенного кэша",
        history.open_received_attachment(LAST.into(), FILE.into()),
    )
    .await
    .unwrap();
    let cached_path = std::path::PathBuf::from(cached.file_path().unwrap());
    assert_ne!(cached_path, path);
    cached.discard_file();
    assert!(!cached_path.exists());
    assert!(cached.file_path().is_none());
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            cached.wait_for_revocation()
        )
        .await
        .is_err()
    );
    auth.logout(&alice.account_id).unwrap();
    step(
        "отзыв доступа после удаления файла миниатюры",
        cached.wait_for_revocation(),
    )
    .await;
    assert!(cached.file_path().is_none());
    assert!(!cached_path.exists());
}

/// Проверяет страницы индекса файлов и отзыв доступа после выхода.
#[tokio::test]
async fn file_gallery_pages_and_logout() {
    let cache = tempfile::tempdir().unwrap();
    let (api, auth, mobile, _, _) = Api::profile_with_cache(None, Some(cache.path())).await;
    let alice = sign_in(&auth, ALICE);
    let history = mobile
        .open_direct_history(alice.clone().into(), generation(&auth, &alice), CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let files = (1..=51)
        .map(|id| format!("[file{id}](urn:file:00000000-0000-0000-0000-{id:012})"))
        .collect::<Vec<_>>()
        .join(" ");
    let row = message(LAST, "03", ALICE, BORIS, &files);
    Api::reply(latest, "200 OK", None, &format!("[{row}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Ready
    })
    .await;
    assert!(matches!(
        history.list_files(false).await,
        Err(MobileHistoryError::ActionFailed)
    ));
    let first = history.list_files(true).await.unwrap();
    assert_eq!(first.items.len(), 50);
    assert!(first.has_more);
    assert!(matches!(
        history
            .open_gallery_file(FIRST.into(), first.items[0].file_id.clone())
            .await,
        Err(MobileReceivedAttachmentError::Unavailable)
    ));
    let item = &first.items[0];
    let body = "gallery preview";
    let (_, lease) = tokio::join!(
        async {
            let request = api
                .request(
                    ALICE,
                    &format!("/files/{}/actions/download", item.file_id),
                    None,
                )
                .await;
            file_response(request, body.len() as u64, body).await;
        },
        history.open_gallery_file(item.message_id.clone(), item.file_id.clone()),
    );
    let lease = lease.unwrap();
    let path = std::path::PathBuf::from(lease.file_path().unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    let second = history.list_files(false).await.unwrap();
    assert_eq!(second.items.len(), 1);
    assert!(!second.has_more);
    assert!(matches!(
        history.list_files(false).await,
        Err(MobileHistoryError::ActionFailed)
    ));
    history.list_files(true).await.unwrap();
    step(
        "отзыв после обновления галереи",
        lease.wait_for_revocation(),
    )
    .await;
    assert!(!path.exists());
    auth.logout(&alice.account_id).unwrap();
    assert!(history.list_files(true).await.is_err());
    assert!(
        step(
            "открытие после выхода",
            history.open_gallery_file(item.message_id.clone(), item.file_id.clone())
        )
        .await
        .is_err()
    );
}
