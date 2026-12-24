//! Подтверждает принадлежность CID точному письму и выдаёт проверенный растровый оригинал.

use super::{MailAttachmentDownload, MailClient, MailError, MailImageRef, MessageDetails};
use crate::context::{OwnerContext, SessionGeneration};
use thiserror::Error;
use uuid::Uuid;

const MAX_INLINE_BYTES: u64 = 5 * 1024 * 1024;

/// Точное положение письма на момент открытия, включая локальный ящик Workspace.
pub struct MailMessageLocation {
    pub id: Uuid,              // UUID письма.
    pub folder: Uuid,          // UUID физической папки.
    pub mailbox: Option<Uuid>, // UUID внешнего ящика. None для локального.
}

/// Ограничивает выбор изображения подтверждённым содержимым письма.
pub enum MailInlineSource<'a> {
    Urn(&'a str), // CID уже выбран из открытого документа в клиенте.
    Document {
        index: usize,       // Индекс из подготовленного HTML.
        safe_html: &'a str, // Исходный документ для сверки его редакции.
        urn: &'a str,       // CID-ссылка этого индекса на момент открытия.
    },
}

/// Объясняет отказ загрузки, включая содержимое неподдерживаемого типа.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum MailInlineError {
    #[error(transparent)]
    Mail(#[from] MailError), // Письмо, CID или сеть не прошли проверку Core.
    #[error("the inline image is not a supported raster")]
    Unsupported, // Метаданные или сигнатура оригинала не подходят.
}

/// Растровые байты и проверенный MIME-тип для локального просмотра.
pub struct MailInlineRaster {
    pub content_type: String,         // PNG, JPEG, GIF или WebP.
    pub file: MailAttachmentDownload, // Оригинал с подтверждением входа при публикации.
}

impl MessageDetails {
    /// Убирает адреса переходов из документа, который уже подготовил санитайзер Core.
    pub fn offline_html(&self) -> Option<String> {
        let mut parts = self.safe_html.as_deref()?.split("<a href=\"");
        let mut offline = parts.next()?.to_owned();
        for part in parts {
            // Санитайзер экранирует кавычки внутри адреса и закрывает атрибут перед тегом.
            let (_, rest) = part.split_once("\">")?;
            offline.push_str("<a>");
            offline.push_str(rest);
        }
        Some(offline)
    }
}

impl MailClient {
    /// Перечитывает письмо до и после скачивания и исключает любые внешние URL.
    pub async fn load_inline_raster(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        location: MailMessageLocation,
        source: MailInlineSource<'_>,
    ) -> Result<MailInlineRaster, MailInlineError> {
        let details = self.get_message(owner, generation, location.id).await?;
        let urn = checked_urn(&details, &location, &source)?;
        let attachment = self.attachment_metadata(owner, generation, urn).await?;
        if attachment.size_bytes > MAX_INLINE_BYTES
            || !matches!(
                attachment.content_type.as_str(),
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            )
        {
            return Err(MailInlineError::Unsupported);
        }
        let file = self
            .download_attachment(owner, generation, &attachment)
            .await?;
        if !matches_raster(&attachment.content_type, file.bytes()) {
            return Err(MailInlineError::Unsupported);
        }
        let details = self.get_message(owner, generation, location.id).await?;
        checked_urn(&details, &location, &source)?;
        Ok(MailInlineRaster {
            content_type: attachment.content_type,
            file,
        })
    }
}

/// Сверяет положение письма, редакцию документа и присутствие CID среди его вложений.
fn checked_urn<'a>(
    details: &MessageDetails,
    location: &MailMessageLocation,
    source: &MailInlineSource<'a>,
) -> Result<&'a str, MailInlineError> {
    let summary = &details.summary;
    if summary.id != location.id
        || summary.folder_id != location.folder
        || summary.mailbox_id != location.mailbox
    {
        return Err(MailError::Forbidden.into());
    }
    let urn = match *source {
        MailInlineSource::Urn(urn)
            if details.image_refs.iter().any(|reference| {
                matches!(reference, MailImageRef::Inline(candidate) if candidate == urn)
            }) => urn,
        MailInlineSource::Document { index, safe_html, urn }
            if details.safe_html.as_deref() == Some(safe_html)
                && matches!(details.image_refs.get(index), Some(MailImageRef::Inline(candidate)) if candidate == urn) => urn,
        _ => return Err(MailError::Forbidden.into()),
    };
    if !summary
        .attachment_urns
        .iter()
        .any(|candidate| candidate == urn)
    {
        return Err(MailError::Forbidden.into());
    }
    Ok(urn)
}

/// Проверяет заголовок растрового оригинала, соответствующий заявленному MIME.
fn matches_raster(content_type: &str, bytes: &[u8]) -> bool {
    match content_type {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}
