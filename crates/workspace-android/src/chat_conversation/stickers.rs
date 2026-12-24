//! Подключает подтверждённый каталог, декодирование и отправку стикера существующим маршрутом.

use super::ChatConversation;
use crate::{
    profile::ProfileServices,
    sections::{SectionReadError, SectionWriteError, parse_resource},
};
use std::sync::Arc;
use workspace_core::{
    auth::SessionSnapshot,
    messenger::{
        sticker_reference::sticker_markdown,
        stickers::{
            StickerCategory, StickerError, StickerListQuery, StickerMediaFormat, WorkspaceSticker,
        },
    },
    runtime::SourceError,
};

/// Фильтр статичных и анимированных карточек каталога.
#[derive(uniffi::Enum)]
pub enum ChatStickerCategory {
    Sticker, // Статичный стикер.
    Gif,     // Анимация GIF.
}

/// Запрос страницы каталога из текущего личного контекста.
#[derive(uniffi::Record)]
pub struct ChatStickerQuery {
    pub query: Option<String>,                 // Текст поиска.
    pub favorite_only: bool,                   // Только личное избранное.
    pub category: Option<ChatStickerCategory>, // Необязательный фильтр типа.
    pub page_marker: Option<String>,           // Непрозрачный курсор той же выборки.
}

/// Метаданные карточки без файлового адреса или пути.
#[derive(uniffi::Record)]
pub struct ChatStickerEntry {
    pub id: String,     // UUID серверного каталога.
    pub title: String,  // Название для списка.
    pub alt: String,    // Описание для семантики изображения.
    pub favorite: bool, // Личное избранное выбранного входа.
}

/// Ограниченная страница карточек и маркер продолжения.
#[derive(uniffi::Record)]
pub struct ChatStickerPage {
    pub items: Vec<ChatStickerEntry>,     // Строки в порядке сервера.
    pub next_page_marker: Option<String>, // None после последней страницы.
}

/// Проверенные байты каталога для локального декодера Android.
#[derive(uniffi::Record)]
pub struct ChatStickerImage {
    pub content_type: String, // Согласованные PNG, WebP или GIF.
    pub bytes: Vec<u8>,       // Целый рисунок, прошедший пределы и сверку Core.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Читает разрешённый каталог стикеров без передачи адресов в оболочку.
    pub async fn list_chat_stickers(
        &self,
        query: ChatStickerQuery,
    ) -> Result<ChatStickerPage, SectionReadError> {
        let (services, session) = self.sticker_session()?;
        let category = query.category.map(|category| match category {
            ChatStickerCategory::Sticker => StickerCategory::Sticker,
            ChatStickerCategory::Gif => StickerCategory::Gif,
        });
        let page = services
            .source
            .stickers(&services.sync)
            .list(
                &session,
                StickerListQuery {
                    q: query.query,
                    favorite: query.favorite_only.then_some(true),
                    category,
                    page_limit: Some(30),
                    page_marker: query.page_marker,
                    ..Default::default()
                },
            )
            .await
            .map_err(sticker_error)?;
        self.sticker_session()?;
        Ok(ChatStickerPage {
            items: page.items.into_iter().map(ChatStickerEntry::from).collect(),
            next_page_marker: page.next_page_marker,
        })
    }

    /// Проверяет доступ к карточке и загружает её через общий защищённый каталог.
    pub async fn load_chat_sticker(
        &self,
        sticker_id: String,
    ) -> Result<ChatStickerImage, SectionReadError> {
        let (services, session) = self.sticker_session()?;
        let catalog = services.source.stickers(&services.sync);
        let card = catalog
            .get(&session, parse_resource(&sticker_id)?)
            .await
            .map_err(sticker_error)?;
        self.sticker_session()?;
        let content = catalog
            .download(&session, &card)
            .await
            .map_err(sticker_error)?;
        self.sticker_session()?;
        Ok(ChatStickerImage {
            content_type: match content.format {
                StickerMediaFormat::Gif => "image/gif",
                StickerMediaFormat::Png => "image/png",
                StickerMediaFormat::Webp => "image/webp",
            }
            .into(),
            bytes: content.bytes,
        })
    }

    /// Сохраняет личное избранное для подтверждённой серверной карточки.
    pub async fn set_chat_sticker_favorite(
        &self,
        sticker_id: String,
        favorite: bool,
    ) -> Result<(), SectionWriteError> {
        let (services, session) = self.sticker_session().map_err(SectionWriteError::from)?;
        services
            .source
            .stickers(&services.sync)
            .set_favorite(&session, parse_resource(&sticker_id)?, favorite)
            .await
            .map_err(sticker_error)
            .map_err(SectionWriteError::from)?;
        self.sticker_session().map_err(SectionWriteError::from)?;
        Ok(())
    }

    /// Ставит один подтверждённый стикер в штатную очередь нативной темы.
    pub async fn send_chat_sticker(&self, sticker_id: String) -> Result<String, SectionWriteError> {
        let (services, session) = self.sticker_session().map_err(SectionWriteError::from)?;
        if !self
            .state
            .lock()
            .await
            .send_target
            .as_ref()
            .is_some_and(|target| target.supports_reply())
        {
            return Err(SectionWriteError::Denied);
        }
        let id = parse_resource(&sticker_id)?;
        services
            .source
            .stickers(&services.sync)
            .get(&session, id)
            .await
            .map_err(sticker_error)
            .map_err(SectionWriteError::from)?;
        self.send_text(sticker_markdown(id)).await
    }
}

impl ChatConversation {
    /// Возвращает снимок только открытия, к которому привязан этот разговор.
    fn sticker_session(&self) -> Result<(Arc<ProfileServices>, SessionSnapshot), SectionReadError> {
        let services = self.services()?;
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        let snapshot = services
            .auth
            .snapshot()
            .into_iter()
            .find(|entry| entry.context == self.owner && entry.generation == self.generation)
            .ok_or(SectionReadError::StaleSession)?;
        Ok((services, snapshot))
    }
}

impl From<WorkspaceSticker> for ChatStickerEntry {
    /// Переносит только реквизиты строки пользовательского каталога.
    fn from(item: WorkspaceSticker) -> Self {
        Self {
            id: item.id.to_string(),
            title: item.title,
            alt: item.alt_text,
            favorite: item.is_favorite,
        }
    }
}

/// Сохраняет отказ доступа отдельно от временного сбоя каталога.
fn sticker_error(error: StickerError) -> SectionReadError {
    match error {
        StickerError::Auth(error) => error.into(),
        StickerError::Unavailable => SectionReadError::NotFound,
        StickerError::InvalidInput | StickerError::ArchiveTooLarge => {
            SectionReadError::InvalidInput
        }
        StickerError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
            SectionReadError::Denied
        }
        StickerError::Source(_) => SectionReadError::Unavailable,
    }
}
