//! Читает неизменяемые оригиналы стикеров с диска и загружает их при промахе.
//! Проверяет поколение входа и защищает запись от поздних ответов на отозванный объект.

use sha2::{Digest, Sha256};
use tokio::task::spawn_blocking;
use uuid::Uuid;

use crate::{
    auth::SessionSnapshot,
    runtime::SourceError,
    storage::media::{CatalogMediaFence, MediaCache, MediaCacheError, MediaKind, MediaNamespace},
};

use super::{
    StickerError, StickerMediaBytes, StickerMediaFormat, Stickers, WorkspaceSticker, sticker_rest,
};
use crate::messenger::media::{MediaLoadKey, unix_seconds};

/// Дисковое хранилище и исходная версия записи для одного обращения к стикеру.
#[derive(Clone)]
pub(super) struct CachedMedia {
    cache: MediaCache,        // Общие копии медиа профиля.
    fence: CatalogMediaFence, // Версия до начала серверной проверки.
}

impl Stickers {
    /// Читает ранее полученную копию этого владельца без запросов к серверу.
    pub async fn open_cached(
        &self,
        session: &SessionSnapshot,
        id: Uuid,
    ) -> Result<Option<StickerMediaBytes>, StickerError> {
        self.ensure_active(session)?;
        let Some(record) = self.media_fence(session, id)? else {
            return Ok(None);
        };
        self.read_media_copy(session, &record).await
    }

    /// Читает готовую копию, затем повторно проверяет поколение и ревизию записи.
    async fn read_media_copy(
        &self,
        session: &SessionSnapshot,
        record: &CachedMedia,
    ) -> Result<Option<StickerMediaBytes>, StickerError> {
        let reading = record.clone();
        let Some(bytes) = spawn_blocking(move || reading.read())
            .await
            .map_err(|_| SourceError::Temporary)??
        else {
            return Ok(None);
        };
        let Some(format) = cached_format(&bytes) else {
            return Ok(None);
        };
        // Могли отозвать сессию или удалить стикер, пока дисковый поток читал файл.
        let current = self.sync.auth().with_active_generation(
            &session.context,
            session.generation,
            || cache_result(record.cache.check_catalog(&record.fence)),
        )??;
        Ok(current.map(|()| StickerMediaBytes { format, bytes }))
    }

    /// Возвращает локальный оригинал, а при промахе загружает и сохраняет файл каталога.
    pub async fn download(
        &self,
        session: &SessionSnapshot,
        card: &WorkspaceSticker,
    ) -> Result<StickerMediaBytes, StickerError> {
        self.load_media(session, card, None).await
    }

    /// После сбоя декодера заменяет копию с указанным SHA-256. Уже исправленную копию возвращает с диска.
    pub async fn recover_cached(
        &self,
        session: &SessionSnapshot,
        card: &WorkspaceSticker,
        failed_digest: [u8; 32],
    ) -> Result<StickerMediaBytes, StickerError> {
        self.load_media(session, card, Some(failed_digest)).await
    }

    /// Сериализует загрузку стикера и проверяет, не записал ли его другой потребитель.
    async fn load_media(
        &self,
        session: &SessionSnapshot,
        card: &WorkspaceSticker,
        failed_digest: Option<[u8; 32]>,
    ) -> Result<StickerMediaBytes, StickerError> {
        let expected = format!(
            "/api/workspace/v1/messenger/stickers/{}/actions/download",
            card.id
        );
        if card.media.url != expected {
            return Err(StickerError::InvalidInput);
        }
        self.ensure_active(session)?;
        let gate = self.sync.media_loads.gate(
            &session.context,
            session.generation,
            MediaLoadKey::Catalog(MediaNamespace::Stickers, card.id),
        );
        let _guard = gate.lock().await;
        let operation = Uuid::new_v4();
        let mut record = self.media_fence(session, card.id)?;
        if let Some(current) = &record
            && let Some(copy) = self.read_media_copy(session, current).await?
        {
            let failed = failed_digest
                .is_some_and(|digest| <[u8; 32]>::from(Sha256::digest(&copy.bytes)) == digest);
            if !failed && copy.format == card.media.format {
                log::debug!(
                    "event=sticker_media op_id={operation} result=hit bytes={}",
                    copy.bytes.len()
                );
                return Ok(copy);
            }
            // Убираем именно проверенную копию, затем заново берём ревизию для загрузки.
            self.reject_media(session, Some(current))?;
            record = self.media_fence(session, card.id)?;
        }

        let token = self.token(session).await?;
        let result = sticker_rest::download(
            &self.rest,
            &session.context,
            &token,
            card.id,
            card.media.format,
        )
        .await;
        self.ensure_active(session)?;
        let bytes = match result {
            Ok(bytes) => {
                log::debug!(
                    "event=sticker_media op_id={operation} result=downloaded bytes={}",
                    bytes.len()
                );
                self.check_media(record.as_ref())?;
                match record {
                    Some(record) => self.store_media(session, record, bytes).await?,
                    None => bytes,
                }
            }
            Err(error) => {
                if error.revokes_cached_media() {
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
    /// Читает оригинал на дисковом потоке под взятой до чтения ревизией.
    fn read(self) -> Result<Option<Vec<u8>>, StickerError> {
        Ok(cache_result(self.cache.read_catalog(
            &self.fence,
            sticker_rest::MAX_MEDIA_BYTES as u64,
            unix_seconds(),
        ))?
        .flatten())
    }
}

/// Определяет формат сохранённого файла. Старые копии содержат только исходные байты.
fn cached_format(bytes: &[u8]) -> Option<StickerMediaFormat> {
    if bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        Some(StickerMediaFormat::Png)
    } else if bytes.len() >= 13 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        Some(StickerMediaFormat::Gif)
    } else if bytes.len() >= 20
        && bytes.starts_with(b"RIFF")
        && matches!(
            bytes.get(8..16),
            Some(b"WEBPVP8 " | b"WEBPVP8L" | b"WEBPVP8X")
        )
    {
        Some(StickerMediaFormat::Webp)
    } else {
        None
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
