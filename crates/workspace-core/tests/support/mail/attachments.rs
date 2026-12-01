//! Проверяет загрузку вложения владельца, чтение оригинала и изоляцию входов по HTTPS.

use sha2::{Digest, Sha256};

use super::*;

const FILE: Uuid = Uuid::from_u128(0x7c8d54b9_19d5_4303_881a_39b24b3bc001);
const NAME: &str = "notes.txt";
const CONTENTS: &str = "project notes";

/// Возвращает квитанцию того же формата, что метаданные Workspace File API.
fn file_record(user: &str) -> Value {
    json!({
        "uuid": FILE, "user_uuid": user, "name": NAME,
        "content_type": "application/octet-stream", "size_bytes": CONTENTS.len(),
        "hash": format!("{:x}", Sha256::digest(CONTENTS.as_bytes())),
    })
}

/// Проверяет multipart ACL владельца, чистый путь метаданных и точные байты файла.
#[tokio::test]
async fn uploads_owner_attachment_and_downloads_the_verified_original() {
    let path = format!("messenger/files/{FILE}");
    let mut upload = Step::post(A, "messenger/files/", None, file_record(A)).status(201);
    upload.multipart = Some((NAME, CONTENTS));
    let mut download = Step::get(A, format!("{path}/actions/download"), Value::Null);
    download.body = CONTENTS.into();
    let server = Server::start(vec![upload, Step::get(A, path, file_record(A)), download]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);

    let uploaded = client
        .upload_attachment(
            &owner,
            generation,
            NAME.into(),
            CONTENTS.as_bytes().to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(uploaded.urn, format!("urn:file:{FILE}"));
    assert_eq!(uploaded.name, NAME);
    let reference = format!("{}?name=untrusted", uploaded.urn);
    let file = client
        .attachment_metadata(&owner, generation, &reference)
        .await
        .unwrap();
    assert_eq!(file.size_bytes, CONTENTS.len() as u64);
    assert_eq!(file.name, NAME);
    assert_eq!(file.urn, reference);

    let (other, other_generation) = server.login(&fixture, B);
    assert!(matches!(
        client
            .download_attachment(&other, other_generation, &file)
            .await,
        Err(MailError::Forbidden)
    ));
    let download = client
        .download_attachment(&owner, generation, &file)
        .await
        .unwrap();
    assert_eq!(download.bytes(), CONTENTS.as_bytes());
    assert_eq!(download.with_valid_access(|| "saved"), Ok("saved"));
    fixture.auth.logout_generation(&owner, generation).unwrap();
    assert_eq!(
        download.with_valid_access(|| -> () {
            panic!("чужой вход не публикует файл")
        }),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    server.verify().await;
}

/// Не подтверждает подменённое содержимое, отказ в доступе и чужую квитанцию загрузки.
#[tokio::test]
async fn rejects_modified_bytes_and_unconfirmed_upload_receipts() {
    let path = format!("messenger/files/{FILE}");
    let mut download = Step::get(A, format!("{path}/actions/download"), Value::Null);
    download.body = "x".repeat(CONTENTS.len());
    let mut upload = Step::post(A, "messenger/files/", None, file_record(B)).status(201);
    upload.multipart = Some((NAME, CONTENTS));
    let server = Server::start(vec![
        Step::get(A, &path, file_record(A)),
        download,
        Step::get(B, &path, Value::Null).status(404),
        upload,
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let (other, other_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    let urn = format!("urn:file:{FILE}");
    assert_eq!(
        client
            .attachment_metadata(&owner, generation, "https://untrusted.example/file")
            .await,
        Err(MailError::Validation)
    );
    let file = client
        .attachment_metadata(&owner, generation, &urn)
        .await
        .unwrap();
    assert!(matches!(
        client.download_attachment(&owner, generation, &file).await,
        Err(MailError::InvalidResponse)
    ));
    assert_eq!(
        client
            .attachment_metadata(&other, other_generation, &urn)
            .await,
        Err(MailError::NotFound)
    );
    assert_eq!(
        client
            .upload_attachment(
                &owner,
                generation,
                NAME.into(),
                CONTENTS.as_bytes().to_vec()
            )
            .await,
        Err(MailError::UnknownWrite)
    );
    server.verify().await;
}
