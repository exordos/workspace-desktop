//! Передаёт каталожные стикеры открытой истории с проверкой входа.

use super::MobileHistorySubscription;
use uuid::Uuid;
use workspace_core::messenger::stickers::StickerListQuery;

use super::MobileHistoryError;

/// Карточка стикера для выбора в открытой истории.
#[derive(uniffi::Record)]
pub struct MobileSticker {
    pub id: String,     // UUID каталога.
    pub title: String,  // Подпись карточки.
    pub favorite: bool, // Личная отметка.
}

/// Страница каталога.
#[derive(uniffi::Record)]
pub struct MobileStickerPage {
    pub rows: Vec<MobileSticker>, // Карточки сервера.
    pub next: Option<String>,     // Маркер следующей страницы.
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Читает каталог для владельца открытой истории.
    pub async fn sticker_page(
        &self,
        query: String,
        favorite: bool,
        marker: Option<String>,
    ) -> Result<MobileStickerPage, MobileHistoryError> {
        let session = self.sticker_session()?;
        let stickers = self.services.source.stickers(&self.services.sync);
        let page = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?
            .spawn(async move {
                stickers
                    .list(
                        &session,
                        StickerListQuery {
                            q: (!query.is_empty()).then_some(query),
                            favorite: favorite.then_some(true),
                            page_marker: marker,
                            ..Default::default()
                        },
                    )
                    .await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        Ok(MobileStickerPage {
            rows: page
                .items
                .into_iter()
                .map(|card| MobileSticker {
                    id: card.id.to_string(),
                    title: card.title,
                    favorite: card.is_favorite,
                })
                .collect(),
            next: page.next_page_marker,
        })
    }

    /// Меняет личное избранное в каталоге.
    pub async fn favorite_sticker(
        &self,
        id: String,
        favorite: bool,
    ) -> Result<(), MobileHistoryError> {
        let id = Uuid::parse_str(&id).map_err(|_| MobileHistoryError::InvalidMessage)?;
        let session = self.sticker_session()?;
        let stickers = self.services.source.stickers(&self.services.sync);
        self.services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?
            .spawn(async move { stickers.set_favorite(&session, id, favorite).await })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        Ok(())
    }

    /// Проверяет карточку и отправляет ссылку обычным сообщением.
    pub async fn send_sticker(&self, id: String) -> Result<String, MobileHistoryError> {
        let id = Uuid::parse_str(&id).map_err(|_| MobileHistoryError::InvalidMessage)?;
        if self.composer.lock().unwrap().encrypted_topic.is_some()
            || !self.address.visible(&self.auth)
        {
            return Err(MobileHistoryError::ComposerUnavailable);
        }
        let session = self.sticker_session()?;
        let stickers = self.services.source.stickers(&self.services.sync);
        let card = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?
            .spawn(async move { stickers.get(&session, id).await })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        self.send_text(workspace_core::messenger::sticker_reference::sticker_markdown(card.id))
            .await
    }

    /// Загружает проверенное Core изображение стикера.
    pub async fn sticker_image(&self, id: String) -> Result<Vec<u8>, MobileHistoryError> {
        let id = Uuid::parse_str(&id).map_err(|_| MobileHistoryError::InvalidMessage)?;
        let session = self.sticker_session()?;
        let stickers = self.services.source.stickers(&self.services.sync);
        let bytes = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?
            .spawn(async move {
                let card = stickers.get(&session, id).await?;
                stickers.download(&session, &card).await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        Ok(bytes.bytes)
    }
}

impl MobileHistorySubscription {
    /// Находит подтверждённую сессию владельца истории.
    fn sticker_session(&self) -> Result<workspace_core::auth::SessionSnapshot, MobileHistoryError> {
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        self.auth
            .snapshot()
            .into_iter()
            .find(|session| {
                session.context == self.address.owner
                    && session.generation == self.address.generation
            })
            .ok_or(MobileHistoryError::SessionUnavailable)
    }
}
