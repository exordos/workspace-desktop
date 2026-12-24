//! Ограничивает скачивание почты маршрутом, актуальной редакцией доступа и бюджетом памяти.

mod rich;

pub use rich::{MailInlineRaster, MailRichDocument};

use std::sync::{Arc, Mutex, OnceLock, Weak};

use tokio::sync::{broadcast, watch};
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    mail::{MAX_MAIL_DOWNLOAD_BYTES, MailChangeKind, MailResource},
    sync::SyncChange,
};

use crate::{
    attachments::{
        AttachmentError, AttachmentRouteAccess, ReadAttachment, WorkspaceAttachmentPreview,
        WorkspaceAttachmentReader, attachment_content_type, attachment_session_revoked,
        preview_limit,
    },
    mail_attachments::{attachment_info, load_draft, load_message, require_urn},
    profile::{ProfileServices, WorkspaceProfile},
    sections::parse_resource,
    session::OwnerContext,
};

/// Почтовая карточка, для которой открыт маршрут.
#[derive(Clone, Copy)]
enum MailObject {
    Message {
        folder: Uuid,
        id: Uuid,
    }, // Физическая папка и письмо.
    Draft {
        mailbox: Option<Uuid>,
        folder: Uuid,
        id: Uuid,
    }, // Ящик, папка и черновик.
}

impl MailObject {
    /// Сопоставляет изменение с исходным объектом, папкой или внешним ящиком.
    fn affected(
        self,
        resource: MailResource,
        id: Uuid,
        message_mailbox: Option<&Option<Uuid>>,
    ) -> bool {
        match self {
            Self::Message {
                folder,
                id: message,
            } => match resource {
                MailResource::Message => id == message,
                MailResource::Folder => id == folder,
                MailResource::Mailbox => message_mailbox.is_none_or(|mailbox| *mailbox == Some(id)),
                _ => false,
            },
            Self::Draft {
                mailbox,
                folder,
                id: draft,
            } => match resource {
                MailResource::Draft => id == draft,
                MailResource::Folder => id == folder,
                MailResource::Mailbox => Some(id) == mailbox,
                _ => false,
            },
        }
    }
}

/// Отзываемое состояние одной открытой карточки.
struct MailRouteState {
    owner: CoreOwner,              // Аккаунт и проект, которым принадлежит карточка.
    generation: SessionGeneration, // Поколение, которым открыта карточка.
    object: MailObject,            // Точный объект и его положение в почте.
    message_mailbox: OnceLock<Option<Uuid>>, // Ящик из первого подтверждённого письма. None внутри означает локальное письмо.
    revisions: watch::Sender<Option<u64>>,   // None после закрытия маршрута.
    readers: Mutex<Vec<Weak<WorkspaceAttachmentReader>>>, // Уже выданные оригиналы, которые нужно освободить.
}

impl MailRouteState {
    /// Проверяет область почтового события, пока внешний ящик уточняется по самому письму.
    fn affected(&self, resource: MailResource, id: Uuid) -> bool {
        self.object
            .affected(resource, id, self.message_mailbox.get())
    }

    /// Закрывает карточку после удаления её подтверждённого ящика.
    fn has_mailbox(&self, id: Uuid) -> bool {
        match self.object {
            MailObject::Message { .. } => self.message_mailbox.get() == Some(&Some(id)),
            MailObject::Draft { mailbox, .. } => mailbox == Some(id),
        }
    }

    /// Сверяет ящик и ссылки с серверной строкой до загрузки и перед выдачей байтов.
    async fn urns(&self, services: &ProfileServices) -> Result<Vec<String>, AttachmentError> {
        match self.object {
            MailObject::Message { folder, id } => {
                let message =
                    load_message(services, &self.owner, self.generation, folder, id).await?;
                let mailbox = self.message_mailbox.get_or_init(|| message.mailbox_id);
                if *mailbox != message.mailbox_id {
                    return Err(AttachmentError::StaleSession);
                }
                Ok(message.attachment_urns)
            }
            MailObject::Draft {
                mailbox,
                folder,
                id,
            } => Ok(
                load_draft(services, &self.owner, self.generation, mailbox, folder, id)
                    .await?
                    .fields
                    .attachment_urns,
            ),
        }
    }

    /// Отзывает предыдущую редакцию или закрывает маршрут и немедленно освобождает копии.
    fn invalidate(&self, close: bool) {
        let mut readers = self.readers.lock().unwrap();
        self.revisions.send_modify(|current| {
            *current = if close {
                None
            } else {
                current.map(|revision| revision.wrapping_add(1))
            };
        });
        for reader in readers.drain(..).filter_map(|reader| reader.upgrade()) {
            reader.stop();
        }
    }

    /// Регистрирует оригинал, только если его редакция ещё действует.
    fn register_reader(
        &self,
        revision: u64,
        reader: &Arc<WorkspaceAttachmentReader>,
    ) -> Result<(), AttachmentError> {
        let mut readers = self.readers.lock().unwrap();
        if *self.revisions.borrow() != Some(revision) {
            return Err(AttachmentError::StaleSession);
        }
        readers.retain(|reader| reader.strong_count() > 0);
        readers.push(Arc::downgrade(reader));
        Ok(())
    }
}

/// Реестр маршрутов, которым профилю ещё разрешено отзывать выданные оригиналы.
#[derive(Default)]
pub(crate) struct MailAttachmentRoutes(Mutex<Vec<Weak<MailRouteState>>>); // Открытые карточки без владения UI.

impl MailAttachmentRoutes {
    /// Запоминает новый маршрут без продления его жизни.
    fn add(&self, route: &Arc<MailRouteState>) {
        let mut routes = self.0.lock().unwrap();
        routes.retain(|route| route.strong_count() > 0);
        routes.push(Arc::downgrade(route));
    }

    /// Отзывает копии точного объекта, который приложение изменило через Core.
    pub(crate) fn changed(
        &self,
        owner: &CoreOwner,
        generation: SessionGeneration,
        resource: MailResource,
        id: Uuid,
    ) {
        self.each(|route| {
            if route.owner == *owner
                && route.generation == generation
                && route.affected(resource, id)
            {
                route.invalidate(false);
            }
        });
    }

    /// Закрывает все карточки вышедшего владельца и сразу освобождает копии.
    pub(crate) fn close_session(&self, owner: &CoreOwner, generation: SessionGeneration) {
        self.each(|route| {
            if route.owner == *owner && route.generation == generation {
                route.invalidate(true);
            }
        });
    }

    /// Отзывает все карточки при закрытии профиля.
    pub(crate) fn close_all(&self) {
        self.each(|route| route.invalidate(true));
    }

    /// Убирает освобождённые карточки и применяет действие к оставшимся.
    fn each(&self, action: impl Fn(&MailRouteState)) {
        self.0.lock().unwrap().retain(|route| {
            if let Some(route) = route.upgrade() {
                action(&route);
                true
            } else {
                false
            }
        });
    }
}

/// Отзываемый файловый маршрут, который Kotlin закрывает при уходе с карточки.
#[derive(uniffi::Object)]
pub struct MailAttachmentRoute {
    profile: Weak<ProfileServices>, // Профиль, подтвердивший контекст.
    route: Arc<MailRouteState>,     // Точный объект и сигнал отзыва.
}

#[uniffi::export]
impl WorkspaceProfile {
    /// Привязывает будущую загрузку к точному письму выбранной папки.
    pub fn mail_message_attachment_route(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
    ) -> Result<Arc<MailAttachmentRoute>, AttachmentError> {
        self.mail_attachment_route(
            owner,
            generation,
            MailObject::Message {
                folder: parse_resource(&folder_id)?,
                id: parse_resource(&message_id)?,
            },
        )
    }

    /// Привязывает будущую загрузку к черновику из выбранных ящика и папки.
    pub fn mail_draft_attachment_route(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: Option<String>,
        folder_id: String,
        draft_id: String,
    ) -> Result<Arc<MailAttachmentRoute>, AttachmentError> {
        self.mail_attachment_route(
            owner,
            generation,
            MailObject::Draft {
                mailbox: mailbox_id.as_deref().map(parse_resource).transpose()?,
                folder: parse_resource(&folder_id)?,
                id: parse_resource(&draft_id)?,
            },
        )
    }
}

impl WorkspaceProfile {
    /// Регистрирует доступ текущего входа и включает наблюдение за его событиями почты.
    fn mail_attachment_route(
        &self,
        owner: OwnerContext,
        generation: u64,
        object: MailObject,
    ) -> Result<Arc<MailAttachmentRoute>, AttachmentError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        services
            .auth
            .with_confirmed_generation(&owner, generation, || ())?;
        if *services.media_closed.borrow() {
            return Err(AttachmentError::StaleSession);
        }
        let route = Arc::new(MailRouteState {
            owner,
            generation,
            object,
            message_mailbox: OnceLock::new(),
            revisions: watch::channel(Some(0)).0,
            readers: Mutex::default(),
        });
        services.mail_attachment_routes.add(&route);
        observe_changes(&services, &route);
        Ok(Arc::new(MailAttachmentRoute {
            profile: Arc::downgrade(&services),
            route,
        }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl MailAttachmentRoute {
    /// Проверяет ссылку, загружает оригинал и выдаёт читателя с тем же отзываемым допуском.
    pub async fn open_attachment(
        &self,
        attachment_id: String,
    ) -> Result<Arc<WorkspaceAttachmentReader>, AttachmentError> {
        self.open_scoped_attachment(attachment_id, false).await
    }

    /// Открывает локальное превью только для разрешённого типа и размера этого письма.
    pub async fn open_attachment_preview(
        &self,
        attachment_id: String,
    ) -> Result<Arc<WorkspaceAttachmentPreview>, AttachmentError> {
        WorkspaceAttachmentPreview::open(self.open_scoped_attachment(attachment_id, true).await?)
    }

    /// Прерывает начатое скачивание и освобождает полученные оригиналы при уходе с карточки.
    pub fn stop(&self) {
        self.route.invalidate(true);
    }
}

impl MailAttachmentRoute {
    /// Проверяет точный оригинал и предел до скачивания байтов.
    async fn open_scoped_attachment(
        &self,
        attachment_id: String,
        preview: bool,
    ) -> Result<Arc<WorkspaceAttachmentReader>, AttachmentError> {
        let services = self
            .profile
            .upgrade()
            .ok_or(AttachmentError::StaleSession)?;
        let route = &self.route;
        let mut revisions = route.revisions.subscribe();
        let revision = (*revisions.borrow()).ok_or(AttachmentError::StaleSession)?;
        let mut closed = services.media_closed.subscribe();
        let permit = services
            .mail_downloads
            .clone()
            .try_acquire_owned()
            .map_err(|_| AttachmentError::Busy)?;
        let transfer = async {
            let urns = route.urns(&services).await?;
            require_urn(&urns, &attachment_id)?;
            let meta = services
                .mail
                .attachment_metadata(&route.owner, route.generation, &attachment_id)
                .await?;
            let limit = if preview {
                preview_limit(attachment_content_type(&meta.content_type).as_deref())?
            } else {
                MAX_MAIL_DOWNLOAD_BYTES as u64
            };
            if meta.size_bytes > limit {
                return Err(AttachmentError::TooLarge);
            }
            let file = services
                .mail
                .download_attachment(&route.owner, route.generation, &meta)
                .await?;
            let urns = route.urns(&services).await?;
            require_urn(&urns, &attachment_id)?;
            Ok((meta, file))
        };
        let (meta, file) = tokio::select! {
            biased;
            _ = revisions.wait_for(|current| *current != Some(revision)) => return Err(AttachmentError::StaleSession),
            _ = closed.wait_for(|closed| *closed) => return Err(AttachmentError::StaleSession),
            _ = attachment_session_revoked(&services, &route.owner, route.generation) => return Err(AttachmentError::StaleSession),
            result = transfer => result?,
        };
        let reader = WorkspaceAttachmentReader::new(
            &services,
            route.owner.clone(),
            route.generation,
            attachment_info(&meta),
            ReadAttachment::Mail {
                file,
                offset: 0,
                _permit: permit,
            },
            AttachmentRouteAccess::Mail {
                revisions,
                expected: revision,
            },
        );
        route.register_reader(revision, &reader)?;
        reader.info()?;
        Ok(reader)
    }
}

impl Drop for MailAttachmentRoute {
    /// Закрывает карточку, если оболочка освободила последний дескриптор.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Обновляет допуск по событиям Core только для исходного владельца и объекта.
fn observe_changes(services: &ProfileServices, route: &Arc<MailRouteState>) {
    let mut updates = services.sync.subscribe();
    let mut closed = route.revisions.subscribe();
    let route = Arc::downgrade(route);
    let _executor = services.enter_realtime();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = closed.wait_for(Option::is_none) => break,
                update = updates.recv() => {
                    let Some(route) = route.upgrade() else { break };
                    match update {
                        Ok(update) if update.context == route.owner && update.generation == route.generation => {
                            if let SyncChange::MailChanged(change) = update.change
                                && route.affected(change.resource, change.id)
                            {
                                let mailbox_removed = change.resource == MailResource::Mailbox
                                    && change.kind == MailChangeKind::Deleted
                                    && route.has_mailbox(change.id);
                                route.invalidate(mailbox_removed);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => route.invalidate(false),
                        Err(broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            }
        }
    });
}
