//! Проверяет доступность медиа через каталог и переиспользует сохранённый оригинал.
//! Пикер и история вызывают один метод независимо от того, как рисуют картинку.

use sha2::{Digest, Sha256};
use tokio::task::spawn_blocking;
use uuid::Uuid;

use crate::{
    auth::SessionSnapshot,
    runtime::SourceError,
    storage::media::{CatalogMediaFence, MediaCache, MediaCacheError, MediaKind, MediaNamespace},
};

use super::{StickerError, StickerMediaBytes, Stickers, WorkspaceSticker, sticker_rest};
use crate::messenger::media::{MediaLoadKey, unix_seconds};

/// Дисковое хранилище и исходная версия записи для одного обращения к стикеру.
#[derive(Clone)]
pub(super) struct CachedMedia {
    cache: MediaCache,        // Общие копии медиа профиля.
    fence: CatalogMediaFence, // Версия до начала серверной проверки.
}

impl Stickers {
    /// Возвращает авторизованные байты. Совпадающая локальная копия получает 304 без тела ответа.
    pub async fn download(
        &self,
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
        let gate = self.sync.media_loads.gate(
            &session.context,
            session.generation,
            MediaLoadKey::Catalog(MediaNamespace::Stickers, card.id),
        );
        let _guard = gate.lock().await;
        let token = self.token(session).await?;
        let record = self.media_fence(session, card.id)?;
        let copy = match record.clone() {
            Some(record) => spawn_blocking(move || record.read())
                .await
                .map_err(|_| SourceError::Temporary)??,
            None => None,
        };
        let operation = Uuid::new_v4();
        let validator = copy.as_ref().map(|(_, validator)| validator.as_str());
        self.ensure_active(session)?;
        let result = sticker_rest::download(
            &self.rest,
            &session.context,
            &token,
            card.id,
            card.media.format,
            validator,
        )
        .await;
        self.ensure_active(session)?;
        let bytes = match result {
            Ok(None) => {
                self.check_media(record.as_ref())?;
                let (bytes, _) = copy.ok_or(SourceError::InvalidResponse)?;
                log::debug!(
                    "event=sticker_media op_id={operation} result=hit bytes={}",
                    bytes.len()
                );
                bytes
            }
            Ok(Some(bytes)) => {
                log::debug!(
                    "event=sticker_media op_id={operation} result=downloaded bytes={}",
                    bytes.len()
                );
                self.check_media(record.as_ref())?;
                match record {
                    Some(record) if copy.is_none_or(|(saved, _)| saved != bytes) => {
                        self.store_media(session, record, bytes).await?
                    }
                    _ => bytes,
                }
            }
            Err(error) => {
                if matches!(error, StickerError::Unavailable) {
                    self.reject_media(session, record.as_ref())?;
                }
                log::debug!("event=sticker_media op_id={operation} result=failed reason={error}");
                return Err(error);
            }
        };
        self.ensure_active(session)?;
        Ok(StickerMediaBytes {
            format: card.media.format,
            bytes,
        })
    }

    /// Берёт версию записи под активным поколением до любого запроса к серверу.
    pub(super) fn media_fence(
        &self,
        session: &SessionSnapshot,
        id: Uuid,
    ) -> Result<Option<CachedMedia>, StickerError> {
        let Some(cache) = self.sync.media_cache() else {
            return Ok(None);
        };
        let result = self.sync.auth().with_active_generation(
            &session.context,
            session.generation,
            || cache.prepare_catalog(MediaNamespace::Stickers, &session.context, id),
        )?;
        Ok(cache_result(result)?.map(|fence| CachedMedia {
            cache: cache.clone(),
            fence,
        }))
    }

    /// Проверяет, что после начала запроса не подтвердилось удаление карточки.
    pub(super) fn check_media(&self, record: Option<&CachedMedia>) -> Result<(), StickerError> {
        if let Some(record) = record {
            cache_result(record.cache.check_catalog(&record.fence))?;
        }
        Ok(())
    }

    /// Закрывает доступ к копии при подтверждённом удалении или отказе каталога.
    pub(super) fn reject_media(
        &self,
        session: &SessionSnapshot,
        record: Option<&CachedMedia>,
    ) -> Result<(), StickerError> {
        let result = self.sync.auth().with_active_generation(
            &session.context,
            session.generation,
            || record.map(|record| record.cache.reject_catalog(&record.fence)),
        )?;
        if let Some(result) = result {
            cache_result(result)?;
            self.sync.note_media_change();
        }
        Ok(())
    }

    /// Записывает байты на дисковом потоке и перед фиксацией повторяет проверку сессии.
    async fn store_media(
        &self,
        session: &SessionSnapshot,
        record: CachedMedia,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>, StickerError> {
        let sync = self.sync.clone();
        let session = session.clone();
        spawn_blocking(move || {
            let staged = cache_result(record.cache.stage_catalog(&bytes))?;
            let published =
                sync.auth()
                    .with_active_generation(
                        &session.context,
                        session.generation,
                        || match staged {
                            Some(staged) => record.cache.publish_catalog(
                                &record.fence,
                                staged,
                                MediaKind::Image,
                                unix_seconds(),
                            ),
                            None => record.cache.check_catalog(&record.fence),
                        },
                    )?;
            if cache_result(published)?.is_some() {
                sync.note_media_change();
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| SourceError::Temporary)?
    }
}

impl CachedMedia {
    /// Считает ETag по тем же байтам, которые будут показаны после 304.
    fn read(self) -> Result<Option<(Vec<u8>, String)>, StickerError> {
        let copy = cache_result(self.cache.read_catalog(
            &self.fence,
            sticker_rest::MAX_MEDIA_BYTES as u64,
            unix_seconds(),
        ))?
        .flatten();
        // Сервер возвращает SHA-256 исходных байтов. Повреждённая копия получит 200 с новым телом.
        Ok(copy.map(|bytes| {
            let validator = format!("\"{:x}\"", Sha256::digest(&bytes));
            (bytes, validator)
        }))
    }
}

/// При сбое диска продолжает работать через сеть. Подтверждённый отзыв запрещает выдачу.
fn cache_result<T>(result: Result<T, MediaCacheError>) -> Result<Option<T>, StickerError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(MediaCacheError::Stale) => Err(StickerError::Unavailable),
        Err(MediaCacheError::TooLarge) => Ok(None),
        Err(error) => {
            log::warn!("event=sticker_media_cache result=failed reason={error}");
            Ok(None)
        }
    }
}
