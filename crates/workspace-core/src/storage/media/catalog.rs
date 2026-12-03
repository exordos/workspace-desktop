//! Хранит медиа из каталогов мессенджера. Переиспользует файлы и бюджет вложений,
//! а актуальность проверяет по версии записи каталога без привязки к сообщению.

use std::io::{Read, Write};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::{context::OwnerContext, storage::StorageError};

use super::{
    MediaCache, MediaCacheError, MediaKind, invalidate_file, owner_key, timestamp, unsigned_column,
    uuid_column,
};

/// Разводит UUID каталогов и UUID файловых вложений в индексе копий.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MediaNamespace {
    Stickers, // Исходные PNG, WebP и GIF каталога Workspace.
}

impl MediaNamespace {
    /// Добавляет префикс к ключу владельца. Старые ключи вложений начинаются с JSON-объекта.
    fn owner(self, owner: &OwnerContext) -> String {
        match self {
            Self::Stickers => format!("stickers:{}", owner_key(owner)),
        }
    }
}

/// Версия записи на момент до сетевой проверки. Удаление делает старые снимки непригодными.
#[derive(Clone)]
pub(crate) struct CatalogMediaFence {
    owner: String, // Владелец с префиксом каталога.
    id: String,    // UUID элемента каталога.
    version: i64,  // Ревизия, которую увеличивает подтверждённый отзыв.
}

impl MediaCache {
    /// Берёт версию копии до начала запроса к каталогу или серверу медиа.
    pub(crate) fn prepare_catalog(
        &self,
        namespace: MediaNamespace,
        owner: &OwnerContext,
        id: Uuid,
    ) -> Result<CatalogMediaFence, MediaCacheError> {
        let owner = namespace.owner(owner);
        let id = id.to_string();
        let connection = self.connection()?;
        let version = catalog_version(&connection, &owner, &id)?;
        Ok(CatalogMediaFence { owner, id, version })
    }

    /// Читает небольшой оригинал для последующей проверки у сервера.
    pub(crate) fn read_catalog(
        &self,
        fence: &CatalogMediaFence,
        max_bytes: u64,
        now: u64,
    ) -> Result<Option<Vec<u8>>, MediaCacheError> {
        let connection = self.connection()?;
        fence.check(&connection)?;
        let object = connection
            .query_row(
                "SELECT id, size FROM messenger_media_objects
                 WHERE owner = ?1 AND file = ?2 AND variant = 0 AND pending = 0",
                params![fence.owner, fence.id],
                |row| Ok((uuid_column(row, 0)?, unsigned_column(row, 1)?)),
            )
            .optional()?;
        let Some((id, size)) = object.filter(|(_, size)| *size <= max_bytes) else {
            return Ok(None);
        };
        let Some(mut file) = self.open_object_file(&connection, id, size, now)? else {
            return Ok(None);
        };
        drop(connection);
        let mut bytes = Vec::with_capacity(size as usize);
        file.file()
            .take(size.saturating_add(1))
            .read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 == size).then_some(bytes))
    }

    /// Проверяет версию перед выдачей байтов после ответа сервера.
    pub(crate) fn check_catalog(&self, fence: &CatalogMediaFence) -> Result<(), MediaCacheError> {
        fence.check(&*self.connection()?)
    }

    /// Публикует оригинал, если каталог не отозвал его с начала передачи.
    pub(crate) fn publish_catalog(
        &self,
        fence: &CatalogMediaFence,
        mut staged: super::MediaTempFile,
        kind: MediaKind,
        now: u64,
    ) -> Result<(), MediaCacheError> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        fence.check(&transaction)?;
        // Старая версия уйдёт через обычную очистку после подтверждения транзакции.
        transaction.execute(
            "UPDATE messenger_media_objects SET pending = 1
             WHERE owner = ?1 AND file = ?2 AND variant = 0 AND pending = 0",
            params![fence.owner, fence.id],
        )?;
        self.install_object_file(&mut staged)?;
        transaction.execute(
            "INSERT INTO messenger_media_objects (id, owner, file, variant, kind, size, used_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6)",
            params![
                staged.id.to_string(),
                fence.owner,
                fence.id,
                kind as i64,
                staged.size as i64,
                timestamp(now)
            ],
        )?;
        transaction.commit()?;
        staged.published = true;
        Ok(())
    }

    /// Готовит целую копию каталога для короткой транзакции публикации.
    pub(crate) fn stage_catalog(
        &self,
        bytes: &[u8],
    ) -> Result<super::MediaTempFile, MediaCacheError> {
        if bytes.len() as u64 > self.max_object_bytes() {
            return Err(MediaCacheError::TooLarge);
        }
        let mut staged = self.stage()?;
        staged.write_all(bytes)?;
        staged.seal()?;
        Ok(staged)
    }

    /// Скрывает отозванную копию и запрещает поздней передаче публиковать её снова.
    pub(crate) fn reject_catalog(&self, fence: &CatalogMediaFence) -> Result<(), MediaCacheError> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if catalog_version(&transaction, &fence.owner, &fence.id)? == fence.version {
            invalidate_file(&transaction, &fence.owner, &fence.id)?;
        }
        transaction.commit()?;
        Ok(())
    }
}

impl CatalogMediaFence {
    /// Отклоняет снимок, взятый до подтверждённого отзыва.
    fn check(&self, connection: &Connection) -> Result<(), MediaCacheError> {
        if catalog_version(connection, &self.owner, &self.id)? != self.version {
            return Err(MediaCacheError::Stale);
        }
        Ok(())
    }
}

/// Читает ревизию объекта. До первого отзыва она равна нулю.
fn catalog_version(connection: &Connection, owner: &str, id: &str) -> Result<i64, StorageError> {
    let version = connection
        .query_row(
            "SELECT version FROM messenger_media_versions WHERE owner = ?1 AND file = ?2",
            params![owner, id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(version.unwrap_or_default())
}
