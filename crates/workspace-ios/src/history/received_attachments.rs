//! Показывает сведения о прямых вложениях и выдаёт временную копию проверенного файла.
//! Рабочий поток истории подтверждает точный адрес, а отдельный поток читает и удаляет копию.

use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use futures::StreamExt;
use tempfile::{Builder as TempBuilder, TempPath};
use tokio::{
    runtime::Builder,
    sync::{oneshot, watch},
};
use uuid::Uuid;
use workspace_core::messenger::{
    files::{MediaFile, OpenMediaError},
    references::media_references,
};
use workspace_core::storage::media::{MediaCacheError, MediaCachePolicy, MediaKind};

use super::preview_directory::{PREVIEW_PREFIX, PreviewDirectory};
use super::{
    Address, Auth, HistoryMessage, HistoryServices, MediaAccess, MobileHistoryDelivery,
    MobileHistorySnapshot, MobileHistoryStatus, MobileHistorySubscription, Worker,
};

/// Подсказка интерфейсу о виде вложения из текста сообщения.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileReceivedAttachmentKind {
    File,  // Обычный файл.
    Image, // Изображение.
    Video, // Видео.
    Audio, // Аудиофайл.
}

/// Карточка вложения подтверждённого сообщения без пути или сетевого адреса.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileReceivedAttachment {
    pub id: String,           // Публичный UUID вложения, сверяемый с исходной строкой.
    pub display_name: String, // Имя для показа, которое может отличаться от оригинала.
    pub kind: MobileReceivedAttachmentKind, // Вид из прямой ссылки.
    pub content_type: Option<String>, // Заявленный MIME из текста, если есть.
    pub size_bytes: Option<u64>, // Заявленный размер в байтах, если есть.
}

/// Причина, которую UI может показать без адреса, имени файла и деталей транспорта.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileReceivedAttachmentError {
    Unavailable, // Нет действующего допуска к этой строке и этому вложению.
    TooLarge,    // Файл превышает лимит кэша одного объекта.
    Unsupported, // MIME подтверждённого ответа не разрешён для системного превью.
    Failed,      // Core не получил целую копию или приложение не смогло подготовить превью.
    Busy,        // Рабочий поток уже принимает запрос на открытие вложения.
}

impl std::fmt::Display for MobileReceivedAttachmentError {
    /// Возвращает стабильное имя причины для FFI.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobileReceivedAttachmentError {}

impl From<OpenMediaError> for MobileReceivedAttachmentError {
    /// Сопоставляет причины Core с сообщениями интерфейса.
    fn from(error: OpenMediaError) -> Self {
        match error {
            OpenMediaError::Cache(MediaCacheError::TooLarge) => Self::TooLarge,
            OpenMediaError::Unconfigured
            | OpenMediaError::Unavailable
            | OpenMediaError::Session(_)
            | OpenMediaError::Cache(MediaCacheError::Unavailable | MediaCacheError::Stale) => {
                Self::Unavailable
            }
            _ => Self::Failed,
        }
    }
}

/// Выделяет прямые ссылки только из обычной строки с точным адресом.
pub(super) fn references(row: &HistoryMessage, address: &Address) -> Vec<MobileReceivedAttachment> {
    if row.stream_id != address.scope.stream_id
        || address
            .scope
            .topic_id
            .is_some_and(|topic| row.topic_id != topic)
    {
        return Vec::new();
    }
    let Some(markdown) = row.body.markdown() else {
        return Vec::new();
    };
    markdown_references(markdown)
}

/// Извлекает метаданные прямых ссылок из проверенного текста.
pub(super) fn markdown_references(markdown: &str) -> Vec<MobileReceivedAttachment> {
    let mut ids = std::collections::HashSet::new();
    media_references(markdown)
        .into_iter()
        .filter(|reference| !reference.file_id.is_nil() && ids.insert(reference.file_id))
        .map(|reference| MobileReceivedAttachment {
            id: reference.file_id.to_string(),
            display_name: reference.name.unwrap_or(reference.label),
            kind: match reference.kind {
                MediaKind::File => MobileReceivedAttachmentKind::File,
                MediaKind::Image => MobileReceivedAttachmentKind::Image,
                MediaKind::Video => MobileReceivedAttachmentKind::Video,
                MediaKind::Audio => MobileReceivedAttachmentKind::Audio,
            },
            content_type: reference.metadata.content_type,
            size_bytes: reference.metadata.size_bytes,
        })
        .collect()
}

/// Запрашивает допуск от окна Core на пару публичных UUID.
pub(super) struct OpenReceivedAttachment {
    message_id: Uuid,    // UUID загруженной подтверждённой строки.
    attachment_id: Uuid, // UUID прямой ссылки именно в этой строке.
    reply: oneshot::Sender<Option<MediaAccess>>, // Допуск, если строка и ссылка ещё в окне.
}

impl Worker {
    /// Выдаёт допуск только к известной строке текущего окна и подтверждённому входу.
    pub(super) fn authorize_preview(&self, request: OpenReceivedAttachment) {
        let access = self
            .media_access
            .as_ref()
            .filter(|_| self.address.visible(&self.auth))
            .filter(|_| self.address.confirmed(&self.auth, || ()).is_some())
            .filter(|_| {
                self.window.as_ref().is_some_and(|window| {
                    window.messages.iter().any(|row| {
                        row.id == request.message_id
                            && references(row, &self.address)
                                .iter()
                                .any(|reference| reference.id == request.attachment_id.to_string())
                    })
                })
            })
            .cloned();
        let _ = request.reply.send(access);
    }
}

/// Точные условия, при которых окно ещё может показывать копию.
struct PreviewRoute {
    auth: Auth,                                        // Подтверждает владельца и поколение.
    address: Arc<Address>,                             // Неизменный адрес окна.
    closed: watch::Receiver<bool>,                     // Отменяет копию при закрытии подписки.
    snapshots: watch::Receiver<MobileHistorySnapshot>, // Убирает копию, когда ссылка исчезла из окна.
    message_id: String,                                // Подтверждённая строка окна.
    attachment_id: String,                             // Прямая ссылка именно в этой строке.
    gallery: Option<(watch::Receiver<u64>, u64)>, // Поколение выданного списка, если источник — галерея.
}

impl PreviewRoute {
    /// Сверяет подписку, вход, текущую тему и видимую связь сообщения с вложением.
    fn current(&self) -> bool {
        !*self.closed.borrow()
            && self.snapshots.has_changed().is_ok()
            && self.address.visible(&self.auth)
            && self.address.confirmed(&self.auth, || ()).is_some()
            && {
                let snapshot = self.snapshots.borrow();
                snapshot.status != MobileHistoryStatus::AccessLost
                    && (self
                        .gallery
                        .as_ref()
                        .map(|(epoch, expected)| {
                            epoch.has_changed().is_ok() && *epoch.borrow() == *expected
                        })
                        .unwrap_or_else(|| {
                            snapshot.rows.iter().any(|row| {
                                row.id == self.message_id
                                    && row.delivery == MobileHistoryDelivery::Confirmed
                                    && row
                                        .received_attachments
                                        .iter()
                                        .any(|item| item.id == self.attachment_id)
                            })
                        }))
            }
    }

    /// Прерывает сетевой запрос при закрытии или исчезновении разрешения окна.
    async fn revoked(&self) {
        let mut closed = self.closed.clone();
        let mut snapshots = self.snapshots.clone();
        while self.current() {
            tokio::select! {
                _ = closed.changed() => {},
                _ = snapshots.changed() => {},
                _ = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
        }
    }
}

/// Приватная копия и читатель Core, который продолжает проверять исходную ссылку.
struct PreviewCopy {
    path: Option<TempPath>, // Случайное имя внутри каталога временных файлов приложения.
    original: MediaFile,    // Действующий читатель, удерживает условие доступа после копирования.
    _directory: Arc<PreviewDirectory>, // Блокировка сохраняется, пока копия может оставаться на диске.
}

/// Внутреннее состояние превью, пока экран или поток отзыва владеют им.
struct PreviewState {
    route: PreviewRoute,              // Допуск оболочки для конкретного окна.
    copy: Mutex<Option<PreviewCopy>>, // None после удаления временных байтов.
    revoked: watch::Sender<bool>,     // True после освобождения копии.
}

impl PreviewState {
    /// Убирает приватный файл и только затем будит наблюдателей.
    fn close(&self) {
        let mut copy = self.copy.lock().unwrap();
        drop(copy.take());
        self.revoked.send_replace(true);
    }

    /// Перепроверяет и допуск окна, и доступ к оригиналу перед использованием пути.
    fn read_path<T>(&self, read: impl FnOnce(&TempPath) -> T) -> Option<T> {
        if self.route.current() {
            let copy = self.copy.lock().unwrap();
            let copy = copy.as_ref()?;
            if let Ok(value) = copy
                .original
                .with_valid_access(|| copy.path.as_ref().map(read))
            {
                return value;
            }
        }
        self.close();
        None
    }

    /// Проверяет доступ даже после удаления временного файла.
    fn access_current(&self) -> bool {
        self.route.current()
            && self
                .copy
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|copy| copy.original.with_valid_access(|| ()).is_ok())
    }

    /// Наблюдает удаление ссылки, выход, закрытие экрана и изменение файла.
    async fn watch_access(&self) {
        let mut revoked = self.revoked.subscribe();
        while !*revoked.borrow_and_update() && self.access_current() {
            tokio::select! {
                _ = revoked.changed() => {},
                _ = self.route.revoked() => {},
                _ = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
        }
        self.close();
    }
}

/// Дескриптор локального файла системного превью на время подтверждённого открытия.
#[derive(uniffi::Object)]
pub struct MobileReceivedAttachmentLease {
    state: Arc<PreviewState>, // Закрывает копию при освобождении объекта Swift.
}

#[uniffi::export]
impl MobileReceivedAttachmentLease {
    /// Выдаёт локальный путь только пока действуют права окна и файла.
    pub fn file_path(&self) -> Option<String> {
        self.state
            .read_path(|path| path.to_str().map(str::to_owned))
            .flatten()
    }

    /// Удаляет временный файл миниатюры, сохраняя наблюдение за правами оригинала.
    pub fn discard_file(&self) {
        if let Some(copy) = self.state.copy.lock().unwrap().as_mut() {
            drop(copy.path.take());
        }
    }

    /// Отзывает разрешение и удаляет временный файл.
    pub fn close(&self) {
        self.state.close();
    }

    /// Возвращается после удаления копии при отзыве Core или закрытии.
    pub async fn wait_for_revocation(&self) {
        let mut revoked = self.state.revoked.subscribe();
        let _ = revoked.wait_for(|removed| *removed).await;
    }
}

impl Drop for MobileReceivedAttachmentLease {
    /// Закрывает копию, когда экран освободил объект.
    fn drop(&mut self) {
        self.close();
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Открывает только UUID вложения подтверждённого сообщения из этого окна.
    pub async fn open_received_attachment(
        &self,
        message_id: String,
        attachment_id: String,
    ) -> Result<Arc<MobileReceivedAttachmentLease>, MobileReceivedAttachmentError> {
        use MobileReceivedAttachmentError::{Busy, Failed, Unavailable};

        let message_id: Uuid = message_id.parse().map_err(|_| Unavailable)?;
        let attachment_id: Uuid = attachment_id.parse().map_err(|_| Unavailable)?;
        let route = PreviewRoute {
            auth: self.auth.clone(),
            address: self.address.clone(),
            closed: self.close.subscribe(),
            snapshots: self.snapshots.clone(),
            message_id: message_id.to_string(),
            attachment_id: attachment_id.to_string(),
            gallery: None,
        };
        if !route.current() {
            return Err(Unavailable);
        }
        let (reply, grant) = oneshot::channel();
        self.previews
            .try_send(OpenReceivedAttachment {
                message_id,
                attachment_id,
                reply,
            })
            .map_err(|error| match error {
                tokio::sync::mpsc::error::TrySendError::Full(_) => Busy,
                tokio::sync::mpsc::error::TrySendError::Closed(_) => Unavailable,
            })?;
        let access = grant.await.ok().flatten().ok_or(Unavailable)?;
        let (sender, receiver) = oneshot::channel();
        let services = self.services.clone();
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Failed)?;
        thread::Builder::new()
            .name("mobile-preview".into())
            .spawn(move || {
                runtime.block_on(prepare_and_watch(
                    route,
                    services,
                    access,
                    message_id,
                    attachment_id,
                    None,
                    sender,
                ));
            })
            .map_err(|_| Failed)?;
        receiver.await.map_err(|_| Failed)?
    }
    /// Открывает только запись ранее выданной страницы файлов этой подписки.
    pub async fn open_gallery_file(
        &self,
        message_id: String,
        file_id: String,
    ) -> Result<Arc<MobileReceivedAttachmentLease>, MobileReceivedAttachmentError> {
        use MobileReceivedAttachmentError::{Busy, Failed, Unavailable};
        let message_id: Uuid = message_id.parse().map_err(|_| Unavailable)?;
        let attachment_id: Uuid = file_id.parse().map_err(|_| Unavailable)?;
        if *self.close.borrow()
            || self.address.confirmed(&self.auth, || ()).is_none()
            || !self.address.visible(&self.auth)
            || self.snapshots.borrow().status != MobileHistoryStatus::Ready
        {
            return Err(Unavailable);
        }
        let mut sessions = std::pin::pin!(self.auth.subscribe());
        let mut closed = self.close.subscribe();
        let (reply, grant) = oneshot::channel();
        self.gallery
            .try_send(super::gallery::GalleryRequest::Open {
                message_id,
                file_id: attachment_id,
                reply,
            })
            .map_err(|error| match error {
                tokio::sync::mpsc::error::TrySendError::Full(_) => Busy,
                tokio::sync::mpsc::error::TrySendError::Closed(_) => Unavailable,
            })?;
        let grant = tokio::select! {
            result = grant => result.ok().flatten(),
            _ = closed.wait_for(|closed| *closed) => None,
            _ = async {
                while self.address.confirmed(&self.auth, || ()).is_some()
                    && sessions.next().await.is_some()
                {}
            } => None,
        };
        let (access, item, epoch) = grant.ok_or(Unavailable)?;
        let route = PreviewRoute {
            auth: self.auth.clone(),
            address: self.address.clone(),
            closed: self.close.subscribe(),
            snapshots: self.snapshots.clone(),
            message_id: message_id.to_string(),
            attachment_id: attachment_id.to_string(),
            gallery: Some((self.gallery_epoch.clone(), epoch)),
        };
        if !route.current() {
            return Err(Unavailable);
        }
        let (sender, receiver) = oneshot::channel();
        let services = self.services.clone();
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Failed)?;
        thread::Builder::new()
            .name("mobile-gallery-preview".into())
            .spawn(move || {
                runtime.block_on(prepare_and_watch(
                    route,
                    services,
                    access,
                    message_id,
                    attachment_id,
                    Some(item),
                    sender,
                ));
            })
            .map_err(|_| Failed)?;
        receiver.await.map_err(|_| Failed)?
    }
}

/// Получает оригинал через Core и следит за разрешением после публикации копии.
async fn prepare_and_watch(
    route: PreviewRoute,
    services: HistoryServices,
    access: MediaAccess,
    message_id: Uuid,
    attachment_id: Uuid,
    gallery_item: Option<workspace_core::storage::media::MediaHistoryItem>,
    mut sender: oneshot::Sender<
        Result<Arc<MobileReceivedAttachmentLease>, MobileReceivedAttachmentError>,
    >,
) {
    use MobileReceivedAttachmentError::{Failed, Unavailable};

    let Some(directory) = services.previews else {
        let _ = sender.send(Err(Failed));
        return;
    };
    let original = tokio::select! {
        biased;
        _ = sender.closed() => return,
        _ = route.revoked() => Err(Unavailable),
        opened = async {
            match gallery_item.as_ref() {
                Some(item) => services.source.open_gallery_media(&services.sync, &access, false, item).await,
                None => services.source.open_media(&services.sync, &access, message_id, attachment_id).await,
            }
        } => {
            opened.map_err(MobileReceivedAttachmentError::from)
        }
    };
    let copy = match original
        .and_then(|file| prepare_copy(file, directory, &route, || sender.is_closed()))
    {
        Ok(copy) => copy,
        Err(error) => {
            let _ = sender.send(Err(error));
            return;
        }
    };
    let (revoked, _) = watch::channel(false);
    let state = Arc::new(PreviewState {
        route,
        copy: Mutex::new(Some(copy)),
        revoked,
    });
    if state.read_path(|_| ()).is_none() {
        let _ = sender.send(Err(Unavailable));
        return;
    }
    if sender
        .send(Ok(Arc::new(MobileReceivedAttachmentLease {
            state: state.clone(),
        })))
        .is_ok()
    {
        state.watch_access().await;
    }
}

/// Записывает ровно проверенный объём в приватный файл со случайным именем.
fn prepare_copy(
    mut original: MediaFile,
    directory: Arc<PreviewDirectory>,
    route: &PreviewRoute,
    cancelled: impl Fn() -> bool,
) -> Result<PreviewCopy, MobileReceivedAttachmentError> {
    use MobileReceivedAttachmentError::{Failed, TooLarge, Unavailable, Unsupported};

    let size = original.size().map_err(|_| Unavailable)?;
    let limit = MediaCachePolicy::default().max_object_bytes;
    if size > limit {
        return Err(TooLarge);
    }
    let suffix = original
        .with_metadata(|metadata| metadata.mime.as_deref().and_then(preview_suffix))
        .map_err(|_| Unavailable)?
        .ok_or(Unsupported)?;
    let mut preview = TempBuilder::new()
        .prefix(PREVIEW_PREFIX)
        .suffix(suffix)
        .tempfile_in(&directory.path)
        .map_err(|_| Failed)?;
    let mut buffer = [0; 64 * 1024];
    let mut copied = 0;
    while copied < size {
        if cancelled() || !route.current() {
            return Err(Unavailable);
        }
        let count = original.read(&mut buffer).map_err(|error| {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                Unavailable
            } else {
                Failed
            }
        })?;
        copied += count as u64;
        if count == 0 || copied > size {
            return Err(Failed);
        }
        preview.write_all(&buffer[..count]).map_err(|_| Failed)?;
    }
    preview.flush().map_err(|_| Failed)?;
    original.with_valid_access(|| ()).map_err(|_| Unavailable)?;
    Ok(PreviewCopy {
        path: Some(preview.into_temp_path()),
        original,
        _directory: directory,
    })
}

/// Выбирает расширение только по MIME из ответа Core и закрывает активные форматы.
fn preview_suffix(content_type: &str) -> Option<&'static str> {
    match content_type
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "application/pdf" => Some(".pdf"),
        "image/jpeg" => Some(".jpg"),
        "image/png" => Some(".png"),
        "image/gif" => Some(".gif"),
        "image/webp" => Some(".webp"),
        "image/heic" => Some(".heic"),
        "image/heif" => Some(".heif"),
        "video/mp4" => Some(".mp4"),
        "video/quicktime" => Some(".mov"),
        "audio/mpeg" => Some(".mp3"),
        "audio/mp4" => Some(".m4a"),
        "audio/wav" | "audio/x-wav" => Some(".wav"),
        "text/plain" => Some(".txt"),
        _ => None,
    }
}
