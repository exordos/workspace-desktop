//! Описывает стикеры Messenger и выполняет авторизованные команды каталога.
//! Сначала идут DTO и валидация, затем вызовы с проверкой поколения сессии.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service, SessionSnapshot},
    runtime::SourceError,
};

use super::rest::{RestClient, stickers as sticker_rest};

/// Максимальный размер входного ZIP по контракту Desktop.
const MAX_ARCHIVE_BYTES: usize = 40 * 1024 * 1024;
/// Точное имя разрешения IAM для управления каталогом.
pub(super) const MANAGE_PERMISSION: &str = "workspace.sticker_catalog.manage";

/// Вид записи каталога, используемый фильтром Messenger.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StickerCategory {
    Gif,     // GIF-анимации.
    Sticker, // Статичные стикеры.
}

impl StickerCategory {
    /// Доступные категории каталога; отдельного серверного списка категорий нет.
    pub const ALL: [Self; 2] = [Self::Gif, Self::Sticker];
}

/// Формат изображения, который сервер обещает вернуть при скачивании.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StickerMediaFormat {
    Gif,  // Анимированный GIF.
    Webp, // WebP-изображение.
    Png,  // PNG-изображение.
}

/// Ссылка и размеры медиа из карточки каталога.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StickerMedia {
    pub format: StickerMediaFormat, // Проверенный серверный формат изображения.
    pub url: String, // Контрактный относительный URL; запрос всегда идёт через авторизованный Messenger.
    pub width: Option<u32>, // Ширина в пикселях, если известна.
    pub height: Option<u32>, // Высота в пикселях, если известна.
}

/// Карточка стикера, включая персональный флаг избранного.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceSticker {
    pub id: Uuid,                  // Публичный UUID каталога.
    pub title: String,             // Название для списка и редактора.
    pub alt_text: String,          // Текстовое описание изображения.
    pub emoji: Vec<String>,        // Подходящие эмодзи.
    pub tags: Vec<String>,         // Поисковые метки.
    pub category: StickerCategory, // GIF или статичный стикер.
    pub media: StickerMedia,       // Метаданные медиа с защищённой ссылкой скачивания.
    pub is_favorite: bool,         // Состояние для текущего пользователя.
}

/// Параметры фильтрации и пагинации каталога.
#[derive(Clone, Debug, Default)]
pub struct StickerListQuery {
    pub q: Option<String>,      // Поиск, максимум 200 Unicode code points.
    pub favorite: Option<bool>, // Фильтр избранного текущего пользователя.
    pub uuid: Vec<Uuid>,        // Не более 100 карточек по UUID.
    pub category: Option<StickerCategory>, // Фильтр GIF или стикеров.
    pub format: Option<StickerMediaFormat>, // Фильтр формата изображения.
    pub page_limit: Option<u8>, // От 1 до 100; по умолчанию 50.
    pub page_marker: Option<String>, // Непрозрачный курсор следующей страницы.
}

/// Страница каталога и курсор следующей страницы, если она существует.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StickerPage {
    pub items: Vec<WorkspaceSticker>, // Карточки в серверном порядке.
    pub next_page_marker: Option<String>, // Нет значения, если следующей страницы нет.
}

/// Изменяемые поля карточки; пустое изменение запрещено.
#[derive(Clone, Debug, Default, Serialize)]
pub struct StickerUpdateBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>, // Новое название.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>, // Новое описание.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<Vec<String>>, // Новый список эмодзи.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>, // Новый список поисковых меток.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<StickerCategory>, // Новая категория.
}

/// Итог пакетного импорта ZIP-архива.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct StickerImportResult {
    pub created: u32,                  // Число новых карточек.
    pub duplicates: u32,               // Число файлов, уже присутствовавших в каталоге.
    pub items: Vec<StickerImportItem>, // Итог для каждого обработанного файла.
}

/// Результат обработки одного файла архива.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct StickerImportItem {
    pub client_id: Uuid,             // UUID файла в запросе.
    pub file: String,                // Имя файла внутри архива.
    pub status: StickerImportStatus, // Создан или найден дубликат.
    pub sticker_uuid: Uuid,          // UUID карточки результата.
}

/// Состояние файла после импорта.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum StickerImportStatus {
    Created,   // Для файла создана новая карточка.
    Duplicate, // Байты уже были в каталоге.
}

/// Скачанные байты изображения с форматом из проверенной карточки.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StickerMediaBytes {
    pub format: StickerMediaFormat, // MIME-тип берётся из контракта карточки.
    pub bytes: Vec<u8>,             // Содержимое медиа.
}

/// Ошибки авторизации, REST-контракта и проверки входных данных каталога.
#[derive(Debug, Error)]
pub enum StickerError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Нет действующей сессии для запроса.
    #[error(transparent)]
    Source(#[from] SourceError), // Сервер отклонил запрос или вернул неверный ответ.
    #[error("invalid sticker query or metadata")]
    InvalidInput, // Запрос или значения полей выходят за пределы контракта.
    #[error("sticker archive exceeds 40 MiB")]
    ArchiveTooLarge, // Архив превышает 40 МиБ.
}

/// Клиент каталога, использующий общий HTTPS transport Messenger.
#[derive(Clone)]
pub struct Stickers {
    rest: Arc<RestClient>, // Настройки соединения и общий клиент запросов Messenger.
}

impl Stickers {
    /// Создаёт клиент каталога на общем HTTP transport Messenger.
    pub(super) fn new(rest: Arc<RestClient>) -> Self {
        Self { rest }
    }

    /// Загружает страницу с проверкой фильтров и поколения входа.
    pub async fn list(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        query: StickerListQuery,
    ) -> Result<StickerPage, StickerError> {
        validate_query(&query)?;
        let token = token(auth, session).await?;
        let result = sticker_rest::list(&self.rest, &session.context, &token, &query).await?;
        ensure_active(auth, session)?;
        Ok(result)
    }

    /// Загружает одну карточку; 404 означает недоступный стикер.
    pub async fn get(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        id: Uuid,
    ) -> Result<WorkspaceSticker, StickerError> {
        let token = token(auth, session).await?;
        let result = sticker_rest::get(&self.rest, &session.context, &token, id).await?;
        ensure_active(auth, session)?;
        Ok(result)
    }

    /// Скачивает медиа только с ожидаемого endpoint карточки.
    pub async fn download(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        card: &WorkspaceSticker,
    ) -> Result<StickerMediaBytes, StickerError> {
        let expected = format!(
            "/api/workspace/v1/messenger/stickers/{}/actions/download",
            card.id
        );
        if card.media.url != expected {
            return Err(StickerError::InvalidInput);
        }
        let token = token(auth, session).await?;
        let bytes = sticker_rest::download(
            &self.rest,
            &session.context,
            &token,
            card.id,
            card.media.format,
        )
        .await?;
        ensure_active(auth, session)?;
        Ok(StickerMediaBytes {
            format: card.media.format,
            bytes,
        })
    }

    /// Меняет флаг избранного на сервере для текущего пользователя.
    pub async fn set_favorite(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        id: Uuid,
        favorite: bool,
    ) -> Result<(), StickerError> {
        let token = token(auth, session).await?;
        sticker_rest::set_favorite(&self.rest, &session.context, &token, id, favorite).await?;
        ensure_active(auth, session)
    }

    /// Проверяет разрешение управления через IAM introspection текущего владельца.
    pub async fn can_manage(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
    ) -> Result<bool, StickerError> {
        let token = token(auth, session).await?;
        let allowed = sticker_rest::can_manage(&self.rest, &session.context, &token).await?;
        ensure_active(auth, session)?;
        Ok(allowed)
    }

    /// Импортирует ZIP-архив; сервер проверяет требуемое IAM-разрешение.
    pub async fn import_archive(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<StickerImportResult, StickerError> {
        if bytes.len() > MAX_ARCHIVE_BYTES || filename.trim().is_empty() {
            return Err(if bytes.len() > MAX_ARCHIVE_BYTES {
                StickerError::ArchiveTooLarge
            } else {
                StickerError::InvalidInput
            });
        }
        let token = token(auth, session).await?;
        let result =
            sticker_rest::import_archive(&self.rest, &session.context, &token, filename, bytes)
                .await?;
        ensure_active(auth, session)?;
        Ok(result)
    }

    /// Проверяет формат полей, затем обновляет карточку на сервере.
    pub async fn update(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        id: Uuid,
        body: StickerUpdateBody,
    ) -> Result<WorkspaceSticker, StickerError> {
        validate_update(&body)?;
        let token = token(auth, session).await?;
        let result = sticker_rest::update(&self.rest, &session.context, &token, id, &body).await?;
        ensure_active(auth, session)?;
        Ok(result)
    }

    /// Удаляет карточку; исторические ссылки после этого станут недоступны.
    pub async fn delete(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
        id: Uuid,
    ) -> Result<(), StickerError> {
        let token = token(auth, session).await?;
        sticker_rest::delete(&self.rest, &session.context, &token, id).await?;
        ensure_active(auth, session)
    }
}

/// Берёт токен только для поколения сессии из запроса.
async fn token(auth: &Auth, session: &SessionSnapshot) -> Result<String, StickerError> {
    Ok(auth
        .access_token_for_generation(&session.context, Service::Messenger, session.generation)
        .await?)
}
/// Отклоняет ответ, если пользователь уже переключил или завершил вход.
fn ensure_active(auth: &Auth, session: &SessionSnapshot) -> Result<(), StickerError> {
    auth.with_active_generation(&session.context, session.generation, || ())?;
    Ok(())
}
/// Проверяет лимиты параметров до сетевого запроса.
fn validate_query(query: &StickerListQuery) -> Result<(), StickerError> {
    if query.q.as_ref().is_some_and(|q| q.chars().count() > 200)
        || query.uuid.len() > 100
        || query.page_limit.is_some_and(|n| n == 0 || n > 100)
        || query.page_marker.as_ref().is_some_and(|m| m.len() > 4096)
    {
        return Err(StickerError::InvalidInput);
    }
    Ok(())
}
/// Проверяет допустимые значения редактируемых полей.
fn validate_update(body: &StickerUpdateBody) -> Result<(), StickerError> {
    let nonempty = body.title.is_some()
        || body.alt_text.is_some()
        || body.emoji.is_some()
        || body.tags.is_some()
        || body.category.is_some();
    let valid_title = body
        .title
        .as_ref()
        .is_none_or(|v| !v.trim().is_empty() && v.chars().count() <= 200);
    let valid_alt = body
        .alt_text
        .as_ref()
        .is_none_or(|v| v.chars().count() <= 500);
    let valid_emoji = body.emoji.as_ref().is_none_or(|values| {
        values.len() <= 5
            && values
                .iter()
                .all(|v| !v.is_empty() && v.chars().count() <= 128)
    });
    let valid_tags = body.tags.as_ref().is_none_or(|values| {
        values.len() <= 64
            && values
                .iter()
                .all(|v| !v.is_empty() && v.chars().count() <= 64)
            && values.iter().map(|v| v.len()).sum::<usize>() <= 4096
    });
    if !nonempty || !valid_title || !valid_alt || !valid_emoji || !valid_tags {
        return Err(StickerError::InvalidInput);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет граничные значения поиска и размера страницы.
    #[test]
    fn validates_sticker_query_limits() {
        assert!(validate_query(&StickerListQuery::default()).is_ok());
        assert!(
            validate_query(&StickerListQuery {
                q: Some("x".repeat(201)),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_query(&StickerListQuery {
                page_limit: Some(0),
                ..Default::default()
            })
            .is_err()
        );
    }

    /// Проверяет пустые, длинные и допустимые изменения карточки.
    #[test]
    fn validates_sticker_metadata() {
        assert!(validate_update(&StickerUpdateBody::default()).is_err());
        assert!(
            validate_update(&StickerUpdateBody {
                title: Some("  ".to_owned()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_update(&StickerUpdateBody {
                tags: Some(vec!["a".repeat(65)]),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_update(&StickerUpdateBody {
                title: Some("Sticker".to_owned()),
                ..Default::default()
            })
            .is_ok()
        );
        let json = serde_json::to_value(StickerUpdateBody {
            title: Some("Sticker".to_owned()),
            ..Default::default()
        })
        .expect("metadata serializes");
        assert_eq!(json, serde_json::json!({"title": "Sticker"}));
    }
}
