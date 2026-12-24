//! Связывает файловые операции Core с ограниченными потоками Android без строковых путей.

mod preview;

pub use preview::WorkspaceAttachmentPreview;
pub(crate) use preview::preview_limit;

use std::{
    io::Read,
    sync::{Arc, Mutex, Weak},
};

use futures::StreamExt;
use tokio::sync::{OwnedSemaphorePermit, watch};
use workspace_core::{
    auth::AuthError,
    context::{OwnerContext as CoreOwner, SessionGeneration},
    mail::{MAX_MAIL_ATTACHMENT_BYTES, MailAttachmentDownload, MailError},
    messenger::files::{MAX_ATTACHMENT_UPLOAD_BYTES, MediaFile, OpenMediaError},
    storage::media::MediaCacheError,
};

use crate::{
    profile::{ProfileServices, WorkspaceProfile},
    sections::{SectionReadError, SectionWriteError},
    session::{OwnerContext, SessionError},
};

const MAX_CHUNK: usize = 64 * 1024;

/// Причина, которую оболочка может показать без имени, пути и данных запроса.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum AttachmentError {
    #[error("attachment session has closed")]
    StaleSession, // Профиль, владелец, поколение или маршрут сменились.
    #[error("attachment access denied")]
    Denied, // Выбранный вход явно потерял право на операцию.
    #[error("attachment is no longer available")]
    NotFound, // Точной ссылки нет в этой карточке или сервер скрыл файл.
    #[error("invalid attachment data")]
    InvalidInput, // Неподходящий размер порции, пустой файл или неверные поля.
    #[error("attachment exceeds the size limit")]
    TooLarge, // Превышен согласованный предел оригинала.
    #[error("attachment operation canceled")]
    Canceled, // Пользователь закрыл текущий поток.
    #[error("attachment operation is busy")]
    Busy, // Слишком много открытых этапов подготовки.
    #[error("attachment revision changed")]
    Conflict, // Файл уже использован или редакция и её назначение устарели.
    #[error("attachment operation result is unknown")]
    UnknownOutcome, // Сервер мог принять команду.
    #[error("attachment service is unavailable")]
    Unavailable, // Сбой чтения, сети или проверки содержимого.
}

/// Свойства вложения для карточки и системного диалога сохранения.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct WorkspaceAttachmentInfo {
    pub id: String,   // UUID чата или точный идентификатор ссылки в письме.
    pub name: String, // Предлагаемое имя файла, без пути.
    pub content_type: Option<String>, // Подсказка MIME, если источник её передал.
    pub size_bytes: Option<u64>, // Размер оригинала, если источник его подтвердил.
}

/// Ограничивает подготовку файла правилами выбранного раздела.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum AttachmentStagingKind {
    Chat, // Обычное вложение мессенджера.
    Mail, // Файл к серверному почтовому черновику.
}

impl AttachmentStagingKind {
    /// Выбирает действующий предел модуля Core.
    fn limit(self) -> usize {
        match self {
            Self::Chat => MAX_ATTACHMENT_UPLOAD_BYTES,
            Self::Mail => MAX_MAIL_ATTACHMENT_BYTES,
        }
    }
}

/// Приватные байты одного выбранного через Android файла до передачи в Core.
#[derive(uniffi::Object)]
pub struct AttachmentStaging {
    access: AttachmentAccess,     // Исходный профиль, владелец и поколение.
    kind: AttachmentStagingKind,  // Проверенный режим и предел данных.
    name: String,                 // Имя для отправки после очистки.
    content_type: Option<String>, // MIME от Android, валидируется при записи Core.
    data: Mutex<Option<(Vec<u8>, OwnedSemaphorePermit)>>, // None после передачи или отмены.
    canceled: watch::Sender<bool>, // Будит Core и прекращает приём новых порций.
}

/// Байты одной уже принятой попытки с сигналом остановки.
pub(crate) struct StagedAttachment {
    pub(crate) name: String,                    // Проверенное отображаемое имя.
    pub(crate) content_type: Option<String>,    // Подсказка типа от Android.
    pub(crate) bytes: Vec<u8>,                  // Снимок ровно одной попытки.
    pub(crate) canceled: watch::Receiver<bool>, // Остановка открытого объекта подготовки.
    _permit: OwnedSemaphorePermit,              // Освобождает лимит, когда завершается попытка.
}

/// Контекст, который не удерживает профиль после его закрытия.
#[derive(Clone)]
struct AttachmentAccess {
    profile: Weak<ProfileServices>, // Точный экземпляр профиля, создающий поток.
    owner: CoreOwner,               // Аккаунт и проект текущего файла.
    generation: SessionGeneration,  // Поколение, в котором открыт файл.
}

impl AttachmentAccess {
    /// Создаёт отзываемый допуск из подтверждённого профиля.
    fn new(
        profile: &Arc<ProfileServices>,
        owner: CoreOwner,
        generation: SessionGeneration,
    ) -> Self {
        Self {
            profile: Arc::downgrade(profile),
            owner,
            generation,
        }
    }

    /// Выдаёт службы только пока владелец, поколение и профиль остаются актуальными.
    fn services(&self) -> Result<Arc<ProfileServices>, AttachmentError> {
        let services = self
            .profile
            .upgrade()
            .ok_or(AttachmentError::StaleSession)?;
        if *services.media_closed.borrow() {
            return Err(AttachmentError::StaleSession);
        }
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        Ok(services)
    }
}

#[uniffi::export]
impl WorkspaceProfile {
    /// Открывает ограниченный приёмник порций файла, который пользователь выбрал через SAF.
    pub fn create_attachment_staging(
        &self,
        owner: OwnerContext,
        generation: u64,
        name: String,
        content_type: Option<String>,
        kind: AttachmentStagingKind,
    ) -> Result<Arc<AttachmentStaging>, AttachmentError> {
        let services = self.services()?;
        let access = AttachmentAccess::new(&services, owner.into(), SessionGeneration(generation));
        access.services()?;
        let permit = services
            .attachment_staging
            .clone()
            .try_acquire_owned()
            .map_err(|_| AttachmentError::Busy)?;
        Ok(Arc::new(AttachmentStaging {
            access,
            name: attachment_name(&name),
            content_type,
            kind,
            data: Mutex::new(Some((Vec::new(), permit))),
            canceled: watch::channel(false).0,
        }))
    }
}

#[uniffi::export]
impl AttachmentStaging {
    /// Записывает одну порцию до предела раздела, сохраняя исходный контекст.
    pub fn append_chunk(&self, bytes: Vec<u8>) -> Result<(), AttachmentError> {
        if bytes.is_empty() || bytes.len() > MAX_CHUNK {
            return Err(AttachmentError::InvalidInput);
        }
        let services = self.access.services()?;
        let mut data = self.data.lock().unwrap();
        if *self.canceled.borrow() {
            return Err(AttachmentError::Canceled);
        }
        let (stored, _) = data.as_mut().ok_or(AttachmentError::Conflict)?;
        if stored.len() + bytes.len() > self.kind.limit() {
            // После превышения предела нельзя отправить сохранённое начало вместо всего файла.
            self.canceled.send_replace(true);
            data.take();
            return Err(AttachmentError::TooLarge);
        }
        services.auth.with_confirmed_generation(
            &self.access.owner,
            self.access.generation,
            || {
                stored.extend(bytes);
            },
        )?;
        Ok(())
    }

    /// Закрывает приём чанков и отменяет уже переданную попытку, если она выполняется.
    pub fn stop(&self) {
        self.canceled.send_replace(true);
        self.data.lock().unwrap().take();
    }
}

impl AttachmentStaging {
    /// Извлекает снимок один раз, проверив получателя, поколение и профиль.
    pub(crate) fn take(
        &self,
        profile: &Arc<ProfileServices>,
        owner: &CoreOwner,
        generation: SessionGeneration,
        kind: AttachmentStagingKind,
    ) -> Result<StagedAttachment, AttachmentError> {
        if !self.access.profile.ptr_eq(&Arc::downgrade(profile))
            || self.access.owner != *owner
            || self.access.generation != generation
        {
            return Err(AttachmentError::StaleSession);
        }
        if self.kind != kind {
            return Err(AttachmentError::InvalidInput);
        }
        self.access.services()?;
        let canceled = self.canceled.subscribe();
        if *canceled.borrow() {
            return Err(AttachmentError::Canceled);
        }
        let (bytes, permit) = self
            .data
            .lock()
            .unwrap()
            .take()
            .ok_or(AttachmentError::Conflict)?;
        if bytes.is_empty() {
            return Err(AttachmentError::InvalidInput);
        }
        Ok(StagedAttachment {
            name: self.name.clone(),
            content_type: self.content_type.clone(),
            bytes,
            canceled,
            _permit: permit,
        })
    }
}

/// Проверенные файлы двух разделов за одним потоковым FFI.
pub(crate) enum ReadAttachment {
    Chat(Box<MediaFile>), // Core проверяет доступ к физической копии и ссылке при каждом чтении.
    Mail {
        file: MailAttachmentDownload,
        offset: usize,
        _permit: OwnedSemaphorePermit,
    }, // Проверенный Core оригинал, позиция чанка и место в лимите скачиваний.
}

/// Условие, при котором полученная копия ещё принадлежит открытой карточке.
#[derive(Clone)]
pub(crate) enum AttachmentRouteAccess {
    Chat(watch::Receiver<bool>), // Отзыв точного разговора.
    Mail {
        revisions: watch::Receiver<Option<u64>>, // None после закрытия карточки.
        expected: u64,                           // Редакция доступа, подтвердившая эту копию.
    },
}

impl AttachmentRouteAccess {
    /// Проверяет, что исходная карточка открыта и не отозвала эту редакцию файла.
    fn is_current(&self) -> bool {
        match self {
            Self::Chat(route) => !*route.borrow() && route.has_changed().is_ok(),
            Self::Mail {
                revisions,
                expected,
            } => *revisions.borrow() == Some(*expected) && revisions.has_changed().is_ok(),
        }
    }
}

/// Читает ограниченные порции файла без выдачи пути и сетевого адреса.
#[derive(uniffi::Object)]
pub struct WorkspaceAttachmentReader {
    access: AttachmentAccess,            // Профиль и вход, выдавшие поток.
    info: WorkspaceAttachmentInfo,       // Подтверждённое предлагаемое имя и размер.
    route: AttachmentRouteAccess,        // Отзываемый допуск точной открытой карточки.
    file: Mutex<Option<ReadAttachment>>, // None после stop.
}

impl WorkspaceAttachmentReader {
    /// Привязывает исходный файл к профилю и точному открытому маршруту.
    pub(crate) fn new(
        profile: &Arc<ProfileServices>,
        owner: CoreOwner,
        generation: SessionGeneration,
        info: WorkspaceAttachmentInfo,
        file: ReadAttachment,
        route: AttachmentRouteAccess,
    ) -> Arc<Self> {
        Arc::new(Self {
            access: AttachmentAccess::new(profile, owner, generation),
            info,
            route,
            file: Mutex::new(Some(file)),
        })
    }

    /// Проверяет, что поколение и маршрут ещё позволяют выдавать метаданные или байты.
    fn verify(&self) -> Result<(), AttachmentError> {
        self.access.services()?;
        if !self.route.is_current() {
            return Err(AttachmentError::StaleSession);
        }
        Ok(())
    }
}

#[uniffi::export]
impl WorkspaceAttachmentReader {
    /// Возвращает свойства после повторной проверки исходного доступа.
    pub fn info(&self) -> Result<WorkspaceAttachmentInfo, AttachmentError> {
        self.verify()?;
        let file = self.file.lock().unwrap();
        let info = match file.as_ref().ok_or(AttachmentError::Canceled)? {
            ReadAttachment::Chat(file) => file
                .with_valid_access(|| self.info.clone())
                .map_err(|_| AttachmentError::StaleSession),
            ReadAttachment::Mail { file, .. } => file
                .with_valid_access(|| self.info.clone())
                .map_err(Into::into),
        }?;
        self.verify()?;
        Ok(info)
    }

    /// Читает не более 64 КиБ на фоновом потоке Kotlin. Пустая порция означает конец.
    pub fn read_chunk(&self, limit: u32) -> Result<Vec<u8>, AttachmentError> {
        let limit = limit as usize;
        if limit == 0 || limit > MAX_CHUNK {
            return Err(AttachmentError::InvalidInput);
        }
        self.verify()?;
        let mut file = self.file.lock().unwrap();
        let bytes = match file.as_mut().ok_or(AttachmentError::Canceled)? {
            ReadAttachment::Chat(file) => {
                let mut bytes = vec![0; limit];
                let used = file.read(&mut bytes).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::PermissionDenied {
                        AttachmentError::StaleSession
                    } else {
                        AttachmentError::Unavailable
                    }
                })?;
                bytes.truncate(used);
                bytes
            }
            ReadAttachment::Mail { file, offset, .. } => file.with_valid_access(|| {
                let end = (*offset + limit).min(file.bytes().len());
                let bytes = file.bytes()[*offset..end].to_vec();
                *offset = end;
                bytes
            })?,
        };
        self.verify()?;
        Ok(bytes)
    }

    /// Сразу освобождает копию и прекращает чтение.
    pub fn stop(&self) {
        self.file.lock().unwrap().take();
    }
}

/// Переводит имя из метаданных или SAF в одну компоненту для подсказки Android.
pub(crate) fn attachment_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let sanitized: String = name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect();
    if matches!(sanitized.as_str(), "" | "." | "..") {
        "attachment".into()
    } else {
        sanitized
    }
}

/// Принимает простой MIME для системного диалога, оставляя выбор по умолчанию для ошибочного значения.
pub(crate) fn attachment_content_type(value: &str) -> Option<String> {
    let essence = value.split(';').next()?.trim();
    let (major, minor) = essence.split_once('/')?;
    let token = |text: &str| {
        !text.is_empty()
            && text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.' | b'_')
            })
    };
    (token(major) && token(minor)).then(|| essence.to_ascii_lowercase())
}

/// Ждёт перехода исходного входа в состояние, где больше нельзя продолжать передачу.
pub(crate) async fn attachment_session_revoked(
    services: &ProfileServices,
    owner: &CoreOwner,
    generation: SessionGeneration,
) {
    let mut changes = Box::pin(services.auth.subscribe());
    while services
        .auth
        .with_confirmed_generation(owner, generation, || ())
        .is_ok()
    {
        if changes.next().await.is_none() {
            break;
        }
    }
}

impl From<SessionError> for AttachmentError {
    /// Использует те же категории сессии, что остальные разделы Android.
    fn from(error: SessionError) -> Self {
        SectionReadError::from(error).into()
    }
}

impl From<AuthError> for AttachmentError {
    /// Сохраняет признак устаревшего поколения или отказа.
    fn from(error: AuthError) -> Self {
        SectionReadError::from(error).into()
    }
}

impl From<SectionReadError> for AttachmentError {
    /// Переносит ошибку подтверждения строки в файловую операцию.
    fn from(error: SectionReadError) -> Self {
        match error {
            SectionReadError::StaleSession => Self::StaleSession,
            SectionReadError::Denied => Self::Denied,
            SectionReadError::NotFound => Self::NotFound,
            SectionReadError::InvalidInput => Self::InvalidInput,
            SectionReadError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<SectionWriteError> for AttachmentError {
    /// Сохраняет конфликт редакции и неопределённую запись без тела запроса.
    fn from(error: SectionWriteError) -> Self {
        match error {
            SectionWriteError::StaleSession => Self::StaleSession,
            SectionWriteError::Denied => Self::Denied,
            SectionWriteError::NotFound => Self::NotFound,
            SectionWriteError::InvalidInput => Self::InvalidInput,
            SectionWriteError::Unavailable => Self::Unavailable,
            SectionWriteError::Conflict => Self::Conflict,
            SectionWriteError::UnknownOutcome => Self::UnknownOutcome,
        }
    }
}

impl From<MailError> for AttachmentError {
    /// Передаёт почтовые ограничения размера и статусы запроса.
    fn from(error: MailError) -> Self {
        SectionWriteError::from(error).into()
    }
}

impl From<OpenMediaError> for AttachmentError {
    /// Сохраняет тип отказа Core при получении обычной копии.
    fn from(error: OpenMediaError) -> Self {
        match error {
            OpenMediaError::Session(error) => error.into(),
            OpenMediaError::Cache(MediaCacheError::TooLarge) => Self::TooLarge,
            OpenMediaError::Cache(MediaCacheError::Unavailable | MediaCacheError::Stale)
            | OpenMediaError::Unavailable => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}
