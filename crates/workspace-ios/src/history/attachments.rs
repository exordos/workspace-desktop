//! Передаёт временную копию файла в Core, наблюдает загрузку и хранит квитанцию до записи очереди.

use std::{
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
    thread,
};

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::{runtime::Builder, sync::watch};
use workspace_core::messenger::{
    files::{
        AttachmentUpload, AttachmentUploadControl, AttachmentUploadProgress,
        MAX_ATTACHMENT_UPLOAD_BYTES, UploadAttachmentError, UploadedAttachment,
    },
    send::CurrentPlainSendTarget,
};

use super::{Address, HistoryServices, MobileHistoryError, MobileHistorySubscription, Worker};

/// Возвращает предел исходного файла в байтах для временной копии на iOS.
#[uniffi::export]
pub fn mobile_attachment_max_bytes() -> u64 {
    MAX_ATTACHMENT_UPLOAD_BYTES as u64
}

/// Состояние одной попытки загрузки файла.
#[derive(uniffi::Enum, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileAttachmentUploadStatus {
    Uploading, // Рабочий поток читает копию или передаёт файл.
    Ready,     // Core подтвердил квитанцию и файл можно поставить в очередь.
    Failed,    // Попытка завершилась до получения действующей квитанции.
    Canceled,  // Экран или пользователь отменил попытку.
}

/// Причина, которую экран может показать без имени файла и деталей транспорта.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileAttachmentError {
    Empty,             // Нулевой размер запрещён.
    TooLarge,          // Файл превысил местный или серверный предел.
    InvalidFile,       // Путь, формат или метаданные не прошли проверку.
    Unreadable,        // Временная копия исчезла или недоступна.
    Unavailable,       // Точная тема, политика или подтверждённый вход изменились.
    Rejected,          // Сервер отказал в загрузке.
    Unconfirmed,       // Сервер мог создать файл, квитанция не получена.
    WorkerUnavailable, // Рабочий поток загрузки не запустился.
}

impl std::fmt::Display for MobileAttachmentError {
    /// Возвращает стабильное имя причины для FFI.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobileAttachmentError {}

/// Последний прогресс, известный Rust для одной попытки.
#[derive(uniffi::Record, Clone)]
pub struct MobileAttachmentUploadSnapshot {
    pub status: MobileAttachmentUploadStatus, // Состояние попытки.
    pub loaded_bytes: u64,                    // Байты файла, прочитанные HTTP-клиентом.
    pub total_bytes: u64,                     // Размер файла в байтах.
    pub failure: Option<MobileAttachmentError>, // Причина есть только у Failed.
}

/// Размеры отправляемого медиа с учётом ориентации в просмотре.
#[derive(uniffi::Record)]
pub struct MobileAttachmentDimensions {
    pub width: u32,  // Ширина в пикселях.
    pub height: u32, // Высота в пикселях.
}

/// Данные проверенной копии из области временных файлов приложения.
struct StagedFile {
    path: String,                                   // Абсолютный путь к payload.
    filename: String, // Последний компонент исходного имени, независимо от имени копии.
    content_type: String, // MIME из системного выбора.
    byte_count: u64,  // Размер копии, который определила оболочка.
    dimensions: Option<MobileAttachmentDimensions>, // Размеры кадра из системного декодера.
}

/// Данные одного наблюдателя, который получает каждый конечный результат один раз.
struct UploadReader {
    snapshots: watch::Receiver<MobileAttachmentUploadSnapshot>, // Снимки попытки.
    first: bool,                                                // Первый снимок ещё не отдан.
    terminal: bool,                                             // Конечный снимок уже отдан.
}

/// Квитанция одного окна и способ остановить загрузку или освободить подтверждённый файл.
pub(super) struct AttachmentTransfer {
    address: Arc<Address>,          // Точный владелец, поколение и область окна.
    target: CurrentPlainSendTarget, // Замороженное разрешение Core перед загрузкой.
    receipt: Mutex<Option<UploadedAttachment>>, // Квитанция, только пока файл принадлежит черновику.
    stop: watch::Sender<bool>,                  // True при отмене или передаче владения очереди.
}

impl AttachmentTransfer {
    /// Будит загрузку и очистку, синхронизируясь с записью очереди.
    fn stop(&self) {
        let _receipt = self.receipt.lock().unwrap();
        self.stop.send_replace(true);
    }

    /// Передаёт все квитанции одной записи очереди или сохраняет их при ошибке.
    pub(super) fn commit_group(
        transfers: &[Arc<Self>],
        address: &Arc<Address>,
        target: &CurrentPlainSendTarget,
        markdown: String,
        save: impl FnOnce(&CurrentPlainSendTarget, String) -> Result<String, MobileHistoryError>,
    ) -> Result<String, MobileHistoryError> {
        // Повторный дескриптор нельзя запереть дважды и передать очереди дважды.
        for (index, transfer) in transfers.iter().enumerate() {
            if transfers[..index]
                .iter()
                .any(|other| Arc::ptr_eq(other, transfer))
            {
                return Err(MobileHistoryError::ComposerUnavailable);
            }
        }
        let mut receipts = transfers
            .iter()
            .map(|transfer| transfer.receipt.lock().unwrap())
            .collect::<Vec<_>>();
        for (transfer, receipt) in transfers.iter().zip(&receipts) {
            if *transfer.stop.borrow()
                || !Arc::ptr_eq(&transfer.address, address)
                || receipt.is_none()
            {
                return Err(MobileHistoryError::ComposerUnavailable);
            }
            if !target.same_destination(&transfer.target) {
                return Err(MobileHistoryError::DraftDestinationChanged);
            }
        }
        let links = receipts
            .iter()
            .map(|receipt| receipt.as_ref().unwrap().markdown.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let body = if links.is_empty() {
            markdown
        } else if markdown.trim().is_empty() {
            links
        } else {
            format!("{}\n\n{}", links, markdown.trim())
        };
        let id = save(target, body)?;
        for (transfer, receipt) in transfers.iter().zip(&mut receipts) {
            receipt.take();
            transfer.stop.send_replace(true);
        }
        Ok(id)
    }
}

/// Дескриптор загрузки. Удалённый идентификатор остаётся в Rust.
#[derive(uniffi::Object)]
pub struct MobileAttachmentUpload {
    transfer: Arc<AttachmentTransfer>, // Состояние операции и допуск Core.
    reader: AsyncMutex<UploadReader>,  // Последовательное чтение снимков из Swift.
}

#[uniffi::export]
impl MobileAttachmentUpload {
    /// Ждёт новый прогресс или один конечный результат.
    pub async fn next(&self) -> Option<MobileAttachmentUploadSnapshot> {
        let mut reader = self.reader.lock().await;
        if reader.terminal {
            return None;
        }
        if reader.first {
            reader.first = false;
        } else {
            reader.snapshots.changed().await.ok()?;
        }
        let snapshot = reader.snapshots.borrow_and_update().clone();
        reader.terminal = snapshot.status != MobileAttachmentUploadStatus::Uploading;
        Some(snapshot)
    }

    /// Отменяет передачу или снимает готовый файл с черновика.
    pub fn cancel(&self) {
        self.transfer.stop();
    }
}

impl Drop for MobileAttachmentUpload {
    /// Снимает черновик, если экран освободил его дескриптор.
    fn drop(&mut self) {
        self.cancel();
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Запускает одну попытку из приватной временной копии текущего экрана.
    pub fn start_attachment_upload(
        &self,
        file_path: String,
        filename: String,
        content_type: String,
        byte_count: u64,
        dimensions: Option<MobileAttachmentDimensions>,
    ) -> Result<Arc<MobileAttachmentUpload>, MobileAttachmentError> {
        check_count(byte_count)?;
        if filename.is_empty() || filename == "." || filename == ".." || filename.contains('/') {
            return Err(MobileAttachmentError::InvalidFile);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileAttachmentError::Unavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileAttachmentError::Unavailable);
        }
        let target = {
            let composer = self.composer.lock().unwrap();
            if composer.closed {
                return Err(MobileAttachmentError::Unavailable);
            }
            composer
                .target
                .clone()
                .ok_or(MobileAttachmentError::Unavailable)?
        };
        let (stop, _) = watch::channel(false);
        let transfer = Arc::new(AttachmentTransfer {
            address: self.address.clone(),
            target,
            receipt: Mutex::new(None),
            stop,
        });
        let (snapshots, reader) = watch::channel(MobileAttachmentUploadSnapshot {
            status: MobileAttachmentUploadStatus::Uploading,
            loaded_bytes: 0,
            total_bytes: byte_count,
            failure: None,
        });
        let task = transfer.clone();
        let auth = self.auth.clone();
        let services = self.services.clone();
        let closed = self.close.subscribe();
        let staged = StagedFile {
            path: file_path,
            filename,
            content_type,
            byte_count,
            dimensions,
        };
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| MobileAttachmentError::WorkerUnavailable)?;
        thread::Builder::new()
            .name("mobile-attachment".into())
            .spawn(move || {
                runtime.block_on(task.run(auth, services, closed, staged, snapshots));
            })
            .map_err(|_| MobileAttachmentError::WorkerUnavailable)?;
        Ok(Arc::new(MobileAttachmentUpload {
            transfer,
            reader: AsyncMutex::new(UploadReader {
                snapshots: reader,
                first: true,
                terminal: false,
            }),
        }))
    }

    /// Ставит подтверждённое вложение и необязательный текст в общую очередь.
    pub async fn send_attachment(
        &self,
        upload: Arc<MobileAttachmentUpload>,
        markdown: String,
    ) -> Result<String, MobileHistoryError> {
        self.send_attachment_draft(upload, markdown, None, None)
            .await
    }

    /// Ставит несколько подтверждённых файлов в одну запись очереди.
    pub async fn send_attachments_draft(
        &self,
        uploads: Vec<Arc<MobileAttachmentUpload>>,
        markdown: String,
        draft: Option<super::MobileTextDraftVersion>,
        reply_source: Option<String>,
    ) -> Result<String, MobileHistoryError> {
        if uploads.is_empty()
            || uploads
                .iter()
                .any(|upload| !Arc::ptr_eq(&self.address, &upload.transfer.address))
        {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let source = reply_source
            .map(|id| {
                id.parse()
                    .map_err(|_| MobileHistoryError::MessageUnavailable)
            })
            .transpose()?;
        self.request_send(
            markdown,
            uploads
                .into_iter()
                .map(|upload| upload.transfer.clone())
                .collect(),
            draft,
            source,
        )
        .await
    }

    /// Ставит файл в очередь вместе с версией текста, переданной редактором.
    pub async fn send_attachment_draft(
        &self,
        upload: Arc<MobileAttachmentUpload>,
        markdown: String,
        draft: Option<super::MobileTextDraftVersion>,
        reply_source: Option<String>,
    ) -> Result<String, MobileHistoryError> {
        if !Arc::ptr_eq(&self.address, &upload.transfer.address) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let transfer = upload.transfer.clone();
        let source = reply_source
            .map(|id| {
                id.parse()
                    .map_err(|_| MobileHistoryError::MessageUnavailable)
            })
            .transpose()?;
        self.request_send(markdown, vec![transfer], draft, source)
            .await
    }
}

impl AttachmentTransfer {
    /// Ведёт прогресс до квитанции, затем ждёт отправки, отмены либо отзыва окна.
    async fn run(
        &self,
        auth: workspace_core::auth::Auth,
        services: HistoryServices,
        closed: watch::Receiver<bool>,
        staged: StagedFile,
        snapshots: watch::Sender<MobileAttachmentUploadSnapshot>,
    ) {
        let address = &self.address;
        let gate = self.wait_for_access_loss(&auth, &services, closed);
        tokio::pin!(gate);
        let mut stop = self.stop.subscribe();
        let mut gate_ended = false;
        let result = {
            let (progress_tx, mut progress) = watch::channel(AttachmentUploadProgress::default());
            let mut progress_open = true;
            let load = async {
                let read_cancel = stop.clone();
                let upload = tokio::task::spawn_blocking(move || staged.read(&read_cancel))
                    .await
                    .map_err(|_| MobileAttachmentError::Unreadable)??;
                let mut canceled = stop.clone();
                let target = tokio::select! {
                    biased;
                    _ = canceled.wait_for(|stopped| *stopped) => {
                        return Err(MobileAttachmentError::Unavailable);
                    }
                    target = services.source.resolve_current_plain_send(
                        &services.sync,
                        &address.owner,
                        address.generation,
                        address.scope,
                    ) => target.map_err(|_| MobileAttachmentError::Unavailable)?,
                };
                if !target.same_destination(&self.target) {
                    return Err(MobileAttachmentError::Unavailable);
                }
                services
                    .source
                    .upload_attachment_with_control(
                        &services.sync,
                        &address.owner,
                        address.generation,
                        target.history_scope(),
                        upload,
                        AttachmentUploadControl {
                            cancel: Some(stop.clone()),
                            progress: Some(progress_tx),
                        },
                    )
                    .await
                    .map_err(upload_error)
            };
            tokio::pin!(load);
            loop {
                tokio::select! {
                    biased;
                    () = &mut gate, if !gate_ended => {
                        gate_ended = true;
                        self.stop();
                    }
                    result = &mut load => break result,
                    changed = progress.changed(), if progress_open => {
                        progress_open = changed.is_ok();
                        if progress_open {
                            let loaded = progress.borrow_and_update().loaded_bytes;
                            snapshots.send_modify(|snapshot| snapshot.loaded_bytes = loaded);
                        }
                    }
                }
            }
        };
        match result {
            Ok(upload) => {
                let mut receipt = self.receipt.lock().unwrap();
                *receipt = Some(upload);
                if !*self.stop.borrow() {
                    snapshots.send_modify(|snapshot| {
                        snapshot.loaded_bytes = snapshot.total_bytes;
                        snapshot.status = MobileAttachmentUploadStatus::Ready;
                    });
                }
            }
            Err(error) => {
                snapshots.send_modify(|snapshot| {
                    if *self.stop.borrow() {
                        snapshot.status = MobileAttachmentUploadStatus::Canceled;
                    } else {
                        snapshot.status = MobileAttachmentUploadStatus::Failed;
                        snapshot.failure = Some(error);
                    }
                });
                return;
            }
        }
        if !*self.stop.borrow() {
            tokio::select! {
                () = &mut gate => self.stop(),
                _ = stop.wait_for(|stopped| *stopped) => {}
            }
        }
        let upload = self.receipt.lock().unwrap().take();
        if let Some(upload) = upload {
            // При отмене мог успеть прийти ответ. Только эта квитанция разрешает очистку.
            snapshots
                .send_modify(|snapshot| snapshot.status = MobileAttachmentUploadStatus::Canceled);
            let _ = services
                .source
                .discard_uploaded_attachment(&services.sync, upload)
                .await;
        }
    }

    /// Ждёт закрытия, потери сессии или отзыва точной темы исходного окна.
    async fn wait_for_access_loss(
        &self,
        auth: &workspace_core::auth::Auth,
        services: &HistoryServices,
        mut closed: watch::Receiver<bool>,
    ) {
        let address = &self.address;
        let changes = services.sync.subscribe();
        let mut sessions = std::pin::pin!(auth.subscribe());
        let folders = address.folders.as_ref().map(|folders| folders.subscribe());
        tokio::select! {
            _ = closed.wait_for(|closed| *closed) => {},
            () = async {
                while address.confirmed(auth, || ()).is_some() && sessions.next().await.is_some() {}
            } => {},
            () = Worker::wait_for_revocation(address, None, changes) => {},
            () = Worker::wait_for_topic_loss(address, auth, folders) => {},
        }
    }
}

impl StagedFile {
    /// Читает одну ограниченную копию и проверяет фактический размер до передачи в Core.
    fn read(self, stop: &watch::Receiver<bool>) -> Result<AttachmentUpload, MobileAttachmentError> {
        let file = open_staged_file(Path::new(&self.path))?;
        let size = file
            .metadata()
            .map_err(|_| MobileAttachmentError::Unreadable)?
            .len();
        check_count(size)?;
        if size != self.byte_count {
            return Err(MobileAttachmentError::InvalidFile);
        }
        let mut file = file.take(mobile_attachment_max_bytes() + 1);
        let mut bytes = Vec::with_capacity(size as usize);
        let mut block = [0; 64 * 1024];
        loop {
            if *stop.borrow() {
                return Err(MobileAttachmentError::Unavailable);
            }
            let count = file
                .read(&mut block)
                .map_err(|_| MobileAttachmentError::Unreadable)?;
            if count == 0 {
                break;
            }
            let size = bytes.len() + count;
            check_count(size as u64)?;
            bytes.extend_from_slice(&block[..count]);
        }
        if bytes.len() as u64 != self.byte_count {
            return Err(MobileAttachmentError::InvalidFile);
        }
        Ok(AttachmentUpload {
            name: self.filename,
            content_type: self.content_type,
            bytes,
            dimensions: self.dimensions.map(|size| (size.width, size.height)),
        })
    }
}

/// Рано отклоняет пустой или слишком большой файл.
fn check_count(count: u64) -> Result<(), MobileAttachmentError> {
    if count == 0 {
        Err(MobileAttachmentError::Empty)
    } else if count > mobile_attachment_max_bytes() {
        Err(MobileAttachmentError::TooLarge)
    } else {
        Ok(())
    }
}

/// Переносит ошибку Core в словарь состояний экрана.
fn upload_error(error: UploadAttachmentError) -> MobileAttachmentError {
    match error {
        UploadAttachmentError::Empty => MobileAttachmentError::Empty,
        UploadAttachmentError::TooLarge => MobileAttachmentError::TooLarge,
        UploadAttachmentError::InvalidInput => MobileAttachmentError::InvalidFile,
        UploadAttachmentError::Unknown => MobileAttachmentError::Unconfirmed,
        UploadAttachmentError::Rejected(403 | 404)
        | UploadAttachmentError::Destination(_)
        | UploadAttachmentError::Encryption(_)
        | UploadAttachmentError::Session(_)
        | UploadAttachmentError::Storage(_)
        | UploadAttachmentError::Canceled => MobileAttachmentError::Unavailable,
        UploadAttachmentError::Rejected(_) => MobileAttachmentError::Rejected,
    }
}

/// Открывает только файл payload из приватной папки, созданной системным выбором Workspace.
#[cfg(unix)]
fn open_staged_file(path: &Path) -> Result<std::fs::File, MobileAttachmentError> {
    open_staged_file_in(&std::env::temp_dir(), path)
}

/// Удерживает дескрипторы родительских папок и запрещает ссылки при каждом открытии.
#[cfg(unix)]
fn open_staged_file_in(root: &Path, path: &Path) -> Result<std::fs::File, MobileAttachmentError> {
    use std::{
        ffi::CString,
        fs::File,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
    };

    let directory = path.parent().ok_or(MobileAttachmentError::InvalidFile)?;
    let parent = directory
        .parent()
        .ok_or(MobileAttachmentError::InvalidFile)?;
    let name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("workspace-attachment."))
        .filter(|name| name.len() == 8 && name.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or(MobileAttachmentError::InvalidFile)?;
    if !path.is_absolute() || path.file_name().and_then(|name| name.to_str()) != Some("payload") {
        return Err(MobileAttachmentError::InvalidFile);
    }
    let root = root
        .canonicalize()
        .map_err(|_| MobileAttachmentError::Unreadable)?;
    if parent.canonicalize().ok().as_ref() != Some(&root) {
        return Err(MobileAttachmentError::InvalidFile);
    }
    let root = File::open(root).map_err(|_| MobileAttachmentError::Unreadable)?;
    let directory_name = CString::new(format!("workspace-attachment.{name}"))
        .map_err(|_| MobileAttachmentError::InvalidFile)?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // Имена завершаются нулём, а дескриптор корня остаётся открытым на время вызова.
    let directory_fd = unsafe {
        libc::openat(
            root.as_raw_fd(),
            directory_name.as_ptr(),
            flags | libc::O_DIRECTORY,
        )
    };
    if directory_fd < 0 {
        return Err(MobileAttachmentError::InvalidFile);
    }
    // Успешный openat выдал новый дескриптор. File закрывает его при выходе.
    let directory = unsafe { File::from_raw_fd(directory_fd) };
    let directory_meta = directory
        .metadata()
        .map_err(|_| MobileAttachmentError::Unreadable)?;
    // geteuid только читает идентификатор владельца текущего процесса.
    if directory_meta.mode() & 0o077 != 0 || directory_meta.uid() != unsafe { libc::geteuid() } {
        return Err(MobileAttachmentError::InvalidFile);
    }
    // Открываем файл под уже проверенной папкой, даже если исходный путь переименовали.
    let file_fd = unsafe { libc::openat(directory.as_raw_fd(), c"payload".as_ptr(), flags) };
    if file_fd < 0 {
        return Err(MobileAttachmentError::InvalidFile);
    }
    // Успешный openat выдал новый дескриптор. Метаданные читаются с него же.
    let file = unsafe { File::from_raw_fd(file_fd) };
    let meta = file
        .metadata()
        .map_err(|_| MobileAttachmentError::Unreadable)?;
    if !meta.is_file()
        || meta.uid() != directory_meta.uid()
        || meta.mode() & 0o077 != 0
        || meta.nlink() != 1
    {
        return Err(MobileAttachmentError::InvalidFile);
    }
    Ok(file)
}

/// Отклоняет пути на платформах без поддержки проверенного открытия.
#[cfg(not(unix))]
fn open_staged_file(_: &Path) -> Result<std::fs::File, MobileAttachmentError> {
    Err(MobileAttachmentError::InvalidFile)
}
