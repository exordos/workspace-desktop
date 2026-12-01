//! Читает метаданные вложений, скачивает байты и загружает файлы с доступом владельца.
//! Проверяет квитанцию, содержимое файла и применимость результата к текущему входу.

use std::time::Duration;

use reqwest::{
    Response,
    header::ACCEPT_ENCODING,
    multipart::{Form, Part},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::*;

const FILES_PATH: &str = "/api/workspace/v1/messenger/files/";
const FILE_MIME: &str = "application/octet-stream";
const FILE_TIMEOUT: Duration = Duration::from_secs(120);
const RECEIPT_LIMIT: usize = 64 * 1024;
/// Локальный предел для проверяемого оригинала, который хранится в памяти до записи.
pub const MAX_MAIL_DOWNLOAD_BYTES: usize = 50 * 1024 * 1024;

/// Предел загрузки в байтах с запасом под multipart в шлюзе Workspace с лимитом 50 МиБ.
pub const MAX_MAIL_ATTACHMENT_BYTES: usize = 49 * 1024 * 1024;

/// Метаданные файла, подтверждённые API под конкретным входом.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MailAttachment {
    pub urn: String,               // Ссылка для черновика или открытого письма.
    pub name: String,              // Имя, которое сообщил сервер.
    pub size_bytes: u64,           // Размер оригинала, в байтах.
    pub content_type: String,      // MIME-тип оригинала.
    id: Uuid,                      // UUID из ссылки, без её параметров.
    hash: String,                  // SHA-256 ожидаемых байтов.
    owner: OwnerContext,           // Аккаунт и проект, из которых прочитан файл.
    generation: SessionGeneration, // Конкретный вход, подтвердивший доступ.
}

/// Проверенные байты с возможностью сверить доступ перед сохранением.
pub struct MailAttachmentDownload {
    bytes: Vec<u8>,      // Полный оригинал, прошедший проверку размера и SHA-256.
    auth: Auth,          // Проверяет право исходного входа завершить сохранение.
    owner: OwnerContext, // Владелец запроса на скачивание.
    generation: SessionGeneration, // Поколение исходного запроса.
}

impl MailAttachmentDownload {
    /// Даёт проверенные байты для записи во временный файл.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Держит проверку входа до завершения короткой операции публикации файла.
    pub fn with_valid_access<T>(&self, publish: impl FnOnce() -> T) -> Result<T, MailError> {
        Ok(self
            .auth
            .with_active_generation(&self.owner, self.generation, publish)?)
    }
}

/// Серверное представление файла для метаданных и квитанции записи.
#[derive(Deserialize)]
struct FileRow {
    uuid: Uuid,                 // Идентификатор ресурса Workspace.
    project_id: Option<String>, // Проект, если API показал его.
    user_uuid: String,          // Владелец файла.
    stream_uuid: Option<Uuid>,  // Отсутствует у файла с доступом владельца.
    name: String,               // Имя файла без пути назначения.
    content_type: String,       // MIME-тип, сохранённый сервером.
    size_bytes: u64,            // Размер серверного файла.
    hash: String,               // SHA-256, вычисленный сервером.
}

impl FileRow {
    /// Принимает метаданные только для исходного UUID и проекта.
    fn into_attachment(
        self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        urn: String,
    ) -> Result<MailAttachment, MailError> {
        if id.is_nil()
            || self.uuid != id
            || self
                .project_id
                .as_ref()
                .is_some_and(|project| !project.eq_ignore_ascii_case(&owner.project_id))
            || self.name.chars().count() > 255
            || self.content_type.is_empty()
            || self.content_type.len() > 255
            || self.hash.len() != 64
            || !self.hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(MailError::InvalidResponse);
        }
        Ok(MailAttachment {
            urn,
            name: self.name,
            size_bytes: self.size_bytes,
            content_type: self.content_type,
            id,
            hash: self.hash,
            owner: owner.clone(),
            generation,
        })
    }
}

impl MailClient {
    /// Запрашивает метаданные файла без скачивания содержимого.
    pub async fn attachment_metadata(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        urn: &str,
    ) -> Result<MailAttachment, MailError> {
        let id = file_id(urn).ok_or(MailError::Validation)?;
        self.get(owner, generation, &format!("{FILES_PATH}{id}"), &[], |row: FileRow, _| async move {
            row.into_attachment(owner, generation, id, urn.to_owned())
        }).await
    }

    /// Повторно проверяет доступ к файлу и подтверждает размер и SHA-256 скачанных байтов.
    pub async fn download_attachment(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        attachment: &MailAttachment,
    ) -> Result<MailAttachmentDownload, MailError> {
        if attachment.owner != *owner || attachment.generation != generation {
            return Err(MailError::Forbidden);
        }
        let limit = usize::try_from(attachment.size_bytes).map_err(|_| MailError::Validation)?;
        if limit > MAX_MAIL_DOWNLOAD_BYTES {
            return Err(MailError::Validation);
        }
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Mail, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(MailError::InvalidResponse)?;
        url.set_path(&format!("{FILES_PATH}{}/actions/download", attachment.id));
        let result = async {
            let response = self
                .client
                .get(url)
                .header(ACCEPT, FILE_MIME)
                .header(ACCEPT_ENCODING, "identity")
                .bearer_auth(token)
                .timeout(FILE_TIMEOUT)
                .send()
                .await
                .map_err(|_| MailError::Temporary)?;
            check_status(response.status())?;
            let bytes = bounded_body(response, limit).await?;
            let expected = attachment.hash.clone();
            tokio::task::spawn_blocking(move || {
                (bytes.len() == limit && expected.eq_ignore_ascii_case(&digest(&bytes)))
                    .then_some(bytes)
                    .ok_or(MailError::InvalidResponse)
            })
            .await
            .map_err(|_| MailError::Temporary)?
        }
        .await;
        self.auth.with_active_generation(owner, generation, || ())?;
        Ok(MailAttachmentDownload {
            bytes: result?,
            auth: self.auth.clone(),
            owner: owner.clone(),
            generation,
        })
    }

    /// Загружает оригинал ровно одним POST с ACL владельца и проверяет квитанцию.
    pub async fn upload_attachment(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<MailAttachment, MailError> {
        if name.trim().is_empty()
            || name.chars().count() > 255
            || name.chars().any(char::is_control)
            || bytes.len() > MAX_MAIL_ATTACHMENT_BYTES
        {
            return Err(MailError::Validation);
        }
        let size = bytes.len() as u64;
        let (hash, bytes) = tokio::task::spawn_blocking(move || (digest(&bytes), bytes))
            .await
            .map_err(|_| MailError::Temporary)?;
        let file = Part::bytes(bytes)
            .file_name(name.clone())
            .mime_str(FILE_MIME)
            .map_err(|_| MailError::Validation)?;
        let form = Form::new()
            .text("acl", r#"{"mode":"owner"}"#)
            .text("name", name.clone())
            .part("file", file);
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Mail, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(MailError::InvalidResponse)?;
        url.set_path(FILES_PATH);
        let result = async {
            let response = self
                .writer
                .post(url)
                .header(ACCEPT, "application/json")
                .bearer_auth(token)
                .timeout(FILE_TIMEOUT)
                .multipart(form)
                .send()
                .await
                .map_err(|_| MailError::UnknownWrite)?;
            match response.status() {
                StatusCode::CREATED => {}
                StatusCode::BAD_REQUEST
                | StatusCode::PAYLOAD_TOO_LARGE
                | StatusCode::UNPROCESSABLE_ENTITY => return Err(MailError::Validation),
                StatusCode::UNAUTHORIZED => return Err(MailError::Unauthorized),
                StatusCode::FORBIDDEN => return Err(MailError::Forbidden),
                StatusCode::TOO_MANY_REQUESTS => return Err(MailError::Temporary),
                _ => return Err(MailError::UnknownWrite),
            }
            let body = bounded_body(response, RECEIPT_LIMIT)
                .await
                .map_err(|_| MailError::UnknownWrite)?;
            let row: FileRow =
                serde_json::from_slice(&body).map_err(|_| MailError::UnknownWrite)?;
            if !row.user_uuid.eq_ignore_ascii_case(&owner.user_id)
                || row.stream_uuid.is_some()
                || row.name != name
                || !row.content_type.eq_ignore_ascii_case(FILE_MIME)
                || row.size_bytes != size
                || !row.hash.eq_ignore_ascii_case(&hash)
            {
                return Err(MailError::UnknownWrite);
            }
            let id = row.uuid;
            row.into_attachment(owner, generation, id, format!("urn:file:{id}"))
                .map_err(|_| MailError::UnknownWrite)
        }
        .await;
        self.auth
            .with_active_generation(owner, generation, || result)?
    }
}

/// Берёт UUID из ссылки, а её параметры никогда не передаёт в сетевой путь.
fn file_id(urn: &str) -> Option<Uuid> {
    let prefix = "urn:file:";
    if urn.len() > 4096 || !urn.get(..prefix.len())?.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let id = urn[prefix.len()..].split('?').next()?;
    (id.len() == 36)
        .then(|| Uuid::parse_str(id).ok())
        .flatten()
        .filter(|id| !id.is_nil())
}

/// Ограничивает размер ответа даже без заголовка длины.
async fn bounded_body(mut response: Response, limit: usize) -> Result<Vec<u8>, MailError> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(MailError::InvalidResponse);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| MailError::Temporary)? {
        if chunk.len() > limit - body.len() {
            return Err(MailError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Вычисляет SHA-256 в формате файлового API.
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
