//! Выполняет REST-запросы каталога стикеров через общий HTTP-клиент Messenger.
//! Проверяет ответы каталога, курсор страницы и ограничивает адрес скачивания контрактным маршрутом.

use futures::StreamExt;
use reqwest::{
    StatusCode,
    header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, IF_NONE_MATCH},
};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{context::OwnerContext, runtime::SourceError};

use super::super::stickers::{
    StickerCategory, StickerError, StickerImportResult, StickerListQuery, StickerMediaFormat,
    StickerPage, StickerUpdateBody, WorkspaceSticker,
};
use super::{RestClient, check_status, request_error, workspace_origin};

/// Разрешения токена и область, для которой их подтвердил IAM.
#[derive(serde::Deserialize)]
struct Introspection {
    project_id: Option<String>, // Подтверждённый IAM проект; None не принимается.
    user_info: IntrospectionUser, // Пользователь, чьим токеном выполнен запрос.
    permissions: Vec<String>,   // Действующие разрешения текущего входа.
}

/// Идентификатор пользователя, которому IAM выдал токен.
#[derive(serde::Deserialize)]
struct IntrospectionUser {
    uuid: String, // UUID пользователя активной сессии.
}

/// Читает разрешения IAM и принимает их только для текущих проекта и пользователя.
pub(in crate::messenger) async fn can_manage(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
) -> Result<bool, SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path("/api/core/v1/iam/clients/default/actions/introspect");
    let response = rest
        .read
        .get(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .send()
        .await
        .map_err(request_error)?;
    check_status(response.status())?;
    let info: Introspection = parse_json(response).await?;
    if info.project_id.as_deref() != Some(owner.project_id.as_str())
        || info.user_info.uuid != owner.user_id
    {
        return Err(SourceError::InvalidResponse);
    }
    Ok(info
        .permissions
        .iter()
        .any(|permission| permission == super::super::stickers::MANAGE_PERMISSION))
}

const ROOT: &str = "/api/workspace/v1/messenger/stickers/";
/// Максимальный размер отдельного медиафайла по контракту backend.
pub(in crate::messenger) const MAX_MEDIA_BYTES: usize = 10 * 1024 * 1024;

/// Загружает страницу и извлекает курсор из стандартных заголовков Messenger.
pub(in crate::messenger) async fn list(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    query: &StickerListQuery,
) -> Result<StickerPage, SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(ROOT);
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(q) = query.q.as_deref().filter(|v| !v.trim().is_empty()) {
            pairs.append_pair("q", q.trim());
        }
        if let Some(value) = query.favorite {
            pairs.append_pair("favorite", if value { "true" } else { "false" });
        }
        for id in &query.uuid {
            pairs.append_pair("uuid", &id.to_string());
        }
        if let Some(category) = query.category {
            pairs.append_pair("category", category.as_str());
        }
        if let Some(format) = query.format {
            pairs.append_pair("format", format.as_str());
        }
        pairs.append_pair("page_limit", &query.page_limit.unwrap_or(50).to_string());
        if let Some(marker) = query.page_marker.as_deref() {
            pairs.append_pair("page_marker", marker);
        }
    }
    let response = rest
        .read
        .get(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .send()
        .await
        .map_err(request_error)?;
    check_status(response.status())?;
    let marker = response
        .headers()
        .get("X-Pagination-Marker")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let items = parse_json::<Vec<WorkspaceSticker>>(response).await?;
    validate_cards(&items)?;
    Ok(StickerPage {
        items,
        next_page_marker: marker,
    })
}

/// Загружает одну карточку с сервера.
pub(in crate::messenger) async fn get(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    id: Uuid,
) -> Result<WorkspaceSticker, StickerError> {
    let response = rest
        .request(owner, token, &format!("{ROOT}{id}"))?
        .send()
        .await
        .map_err(request_error)?;
    check_media_status(response.status())?;
    let card = parse_json::<WorkspaceSticker>(response).await?;
    if card.id != id {
        return Err(SourceError::InvalidResponse.into());
    }
    validate_card(&card)?;
    Ok(card)
}

/// Скачивает байты или возвращает None, если сервер подтвердил локальную копию.
pub(in crate::messenger) async fn download(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    id: Uuid,
    format: StickerMediaFormat,
    validator: Option<&str>,
) -> Result<Option<Vec<u8>>, StickerError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(&format!("{ROOT}{id}/actions/download"));
    let mut request = rest.read.get(url).header(ACCEPT, "*/*").bearer_auth(token);
    if let Some(validator) = validator {
        request = request.header(IF_NONE_MATCH, validator);
    }
    let response = request.send().await.map_err(request_error)?;
    if response.status() == StatusCode::NOT_MODIFIED && validator.is_some() {
        return Ok(None);
    }
    check_media_status(response.status())?;
    if response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        != Some(format.mime_type())
    {
        return Err(SourceError::InvalidResponse.into());
    }
    if response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|size| size > MAX_MEDIA_BYTES)
    {
        return Err(SourceError::InvalidResponse.into());
    }
    let capacity = response
        .content_length()
        .unwrap_or(0)
        .min(MAX_MEDIA_BYTES as u64) as usize;
    let mut bytes = Vec::with_capacity(capacity);
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(request_error)?;
        if bytes.len().saturating_add(chunk.len()) > MAX_MEDIA_BYTES {
            return Err(SourceError::InvalidResponse.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// Различает подтверждённую недоступность карточки и временную ошибку сервера.
fn check_media_status(status: StatusCode) -> Result<(), StickerError> {
    match status {
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => Err(StickerError::Unavailable),
        status => Ok(check_status(status)?),
    }
}

/// Переключает избранное через стандартное action invoke API.
pub(in crate::messenger) async fn set_favorite(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    id: Uuid,
    favorite: bool,
) -> Result<(), SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(&format!(
        "{ROOT}{id}/actions/{}/invoke",
        if favorite { "star" } else { "unstar" }
    ));
    let response = rest
        .read
        .post(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(request_error)?;
    check_status(response.status())
}

/// Передаёт ZIP в multipart-поле `archive`.
pub(in crate::messenger) async fn import_archive(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    filename: &str,
    bytes: Vec<u8>,
) -> Result<StickerImportResult, SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(&format!("{ROOT}actions/import_archive/invoke"));
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(filename.to_owned())
        .mime_str("application/zip")
        .map_err(|_| SourceError::InvalidResponse)?;
    let form = reqwest::multipart::Form::new().part("archive", part);
    let response = rest
        .read
        .post(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .multipart(form)
        .send()
        .await
        .map_err(request_error)?;
    check_status(response.status())?;
    parse_json(response).await
}

/// Обновляет только переданные поля карточки.
pub(in crate::messenger) async fn update(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    id: Uuid,
    body: &StickerUpdateBody,
) -> Result<WorkspaceSticker, SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(&format!("{ROOT}{id}"));
    let response = rest
        .read
        .put(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .map_err(request_error)?;
    check_status(response.status())?;
    let card = parse_json::<WorkspaceSticker>(response).await?;
    if card.id != id {
        return Err(SourceError::InvalidResponse);
    }
    validate_card(&card)?;
    Ok(card)
}

/// Удаляет карточку с сервера.
pub(in crate::messenger) async fn delete(
    rest: &RestClient,
    owner: &OwnerContext,
    token: &str,
    id: Uuid,
) -> Result<(), SourceError> {
    let mut url = workspace_origin(owner)?;
    url.set_path(&format!("{ROOT}{id}"));
    let response = rest
        .read
        .delete(url)
        .header(ACCEPT, "application/json")
        .bearer_auth(token)
        .send()
        .await
        .map_err(request_error)?;
    if response.status() == StatusCode::NO_CONTENT {
        return Ok(());
    }
    check_status(response.status())
}

/// Разбирает JSON и считает неверный ответ ошибкой контракта.
async fn parse_json<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, SourceError> {
    response.json().await.map_err(request_error)
}
/// Проверяет все карточки до передачи их вызывающему коду.
fn validate_cards(cards: &[WorkspaceSticker]) -> Result<(), SourceError> {
    cards.iter().try_for_each(validate_card)
}
/// Принимает только карточку с безопасным URL и допустимыми размерами.
fn validate_card(card: &WorkspaceSticker) -> Result<(), SourceError> {
    let expected = format!("{ROOT}{}/actions/download", card.id);
    if card.title.trim().is_empty()
        || card.title.chars().count() > 200
        || card.alt_text.chars().count() > 500
        || card.media.url != expected
        || card.media.width == Some(0)
        || card.media.height == Some(0)
    {
        return Err(SourceError::InvalidResponse);
    }
    Ok(())
}

impl StickerCategory {
    /// Возвращает значение фильтра из REST-контракта.
    fn as_str(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Sticker => "sticker",
        }
    }
}
impl StickerMediaFormat {
    /// Возвращает значение фильтра из REST-контракта.
    fn as_str(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Png => "png",
        }
    }

    /// Возвращает обязательный MIME-тип для результата скачивания.
    fn mime_type(self) -> &'static str {
        match self {
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Png => "image/png",
        }
    }
}
