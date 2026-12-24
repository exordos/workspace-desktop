//! Даёт экрану проверить обычное вложение после освобождения оригинала и бюджета чтения.

use super::{
    AttachmentAccess, AttachmentError, AttachmentRouteAccess, ReadAttachment,
    WorkspaceAttachmentInfo, WorkspaceAttachmentReader, attachment_session_revoked,
};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use workspace_core::messenger::files::CachedMediaPreviewPermit;

/// Предел исходного изображения перед локальным декодированием.
const IMAGE_LIMIT: u64 = 5 * 1024 * 1024;
/// Предел текста, который можно показать без открытия внешнего приложения.
const TEXT_LIMIT: u64 = 256 * 1024;

/// Выбирает лимит только по MIME подтверждённых метаданных исходного объекта.
pub(crate) fn preview_limit(content_type: Option<&str>) -> Result<u64, AttachmentError> {
    match content_type {
        Some("image/png" | "image/jpeg" | "image/gif" | "image/webp") => Ok(IMAGE_LIMIT),
        Some("text/plain" | "text/csv") => Ok(TEXT_LIMIT),
        _ => Err(AttachmentError::InvalidInput),
    }
}

/// Открытое превью одного файла. Освобождение байтов сохраняет только отзываемый допуск.
#[derive(uniffi::Object)]
pub struct WorkspaceAttachmentPreview {
    access: AttachmentAccess,     // Точный владелец, профиль и поколение.
    route: AttachmentRouteAccess, // Текущая редакция карточки вложения.
    cache: Option<CachedMediaPreviewPermit>, // Ссылка и версия чат-файла без открытого оригинала.
    info: WorkspaceAttachmentInfo, // Подтверждённые реквизиты в пределах лимита.
    reader: Mutex<Option<Arc<WorkspaceAttachmentReader>>>, // Исходный поток лишь на время чтения.
    closed: watch::Sender<bool>,  // Отзыв превью после ухода с экрана.
}

impl WorkspaceAttachmentPreview {
    /// Создаёт допуск только для поддерживаемого размера и формата точного исходного файла.
    pub(crate) fn open(
        reader: Arc<WorkspaceAttachmentReader>,
    ) -> Result<Arc<Self>, AttachmentError> {
        let info = reader.info()?;
        let limit = preview_limit(info.content_type.as_deref())?;
        if info.size_bytes.ok_or(AttachmentError::InvalidInput)? > limit {
            return Err(AttachmentError::TooLarge);
        }
        let cache = match reader.file.lock().unwrap().as_ref() {
            Some(ReadAttachment::Chat(file)) => Some(
                file.cached_preview_permit()
                    .ok_or(AttachmentError::Denied)?,
            ),
            Some(ReadAttachment::Mail { .. }) => None,
            None => return Err(AttachmentError::Canceled),
        };
        let preview = Arc::new(Self {
            access: reader.access.clone(),
            route: reader.route.clone(),
            cache,
            info,
            reader: Mutex::new(Some(reader)),
            closed: watch::channel(false).0,
        });
        preview.verify()?;
        Ok(preview)
    }

    /// Проверяет отзыв разрешения перед показом и выдачей байтов.
    fn verify(&self) -> Result<(), AttachmentError> {
        self.access.services()?;
        if *self.closed.borrow()
            || !self.route.is_current()
            || self
                .cache
                .as_ref()
                .is_some_and(|permit| !permit.is_current())
        {
            return Err(AttachmentError::StaleSession);
        }
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceAttachmentPreview {
    /// Даёт подтверждённые реквизиты. Вызов перед показом повторно проверяет допуск.
    pub fn info(&self) -> Result<WorkspaceAttachmentInfo, AttachmentError> {
        self.verify()?;
        Ok(self.info.clone())
    }

    /// Передаёт очередную ограниченную порцию для локального декодера Android.
    pub fn read_chunk(&self, limit: u32) -> Result<Vec<u8>, AttachmentError> {
        self.verify()?;
        let reader = self
            .reader
            .lock()
            .unwrap()
            .clone()
            .ok_or(AttachmentError::Canceled)?;
        let bytes = reader.read_chunk(limit)?;
        self.verify()?;
        Ok(bytes)
    }

    /// Закрывает оригинальный поток, сохраняя наблюдение за уже показанным превью.
    pub fn release_bytes(&self) {
        if let Some(reader) = self.reader.lock().unwrap().take() {
            reader.stop();
        }
    }

    /// Ждёт закрытия маршрута, смены точного входа или отзыва исходной копии.
    pub async fn await_invalidated(&self) {
        let Ok(profile) = self.access.services() else {
            self.stop();
            return;
        };
        let mut closed = self.closed.subscribe();
        let mut profile_closed = profile.media_closed.subscribe();
        let cache_revoked = async {
            match self.cache.as_ref() {
                Some(permit) => permit.await_invalidated().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => {}
            _ = profile_closed.wait_for(|closed| *closed) => {}
            _ = self.route.await_invalidated() => {}
            _ = attachment_session_revoked(&profile, &self.access.owner, self.access.generation) => {}
            _ = cache_revoked => {}
        }
        self.stop();
    }

    /// Отзывает разрешение на показ и освобождает оставшийся поток.
    pub fn stop(&self) {
        self.closed.send_replace(true);
        self.release_bytes();
    }
}

impl AttachmentRouteAccess {
    /// Ждёт отзыва редакции, включая изменения карточки письма без выхода из профиля.
    async fn await_invalidated(&self) {
        match self.clone() {
            Self::Chat(mut route) => {
                let _ = route.wait_for(|closed| *closed).await;
            }
            Self::Mail {
                mut revisions,
                expected,
            } => {
                let _ = revisions
                    .wait_for(|current| *current != Some(expected))
                    .await;
            }
        }
    }
}
