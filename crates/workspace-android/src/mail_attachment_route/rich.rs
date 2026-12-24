//! Открывает очищенный HTML и локальные CID только в пределах живого маршрута письма.

use super::*;
use std::future::Future;
use workspace_core::mail::{
    MailImageRef, MailInlineError, MailInlineSource, MailMessageLocation, MessageDetails,
};

/// Растровые байты, которые Core проверил для текущего документа.
#[derive(uniffi::Record)]
pub struct MailInlineRaster {
    pub content_type: String, // Проверенный тип PNG, JPEG, GIF или WebP.
    pub bytes: Vec<u8>,       // Локальные байты для декодирования в открытом письме.
}

/// Подтверждённая редакция HTML. Ссылки на файлы и внешние адреса остаются в Rust.
#[derive(uniffi::Object)]
pub struct MailRichDocument {
    profile: Weak<ProfileServices>, // Профиль, на котором открыто письмо.
    route: Weak<MailRouteState>,    // Документ действует только пока живёт маршрут.
    revision: u64,                  // Редакция доступа на момент чтения.
    folder: Uuid,                   // Исходная физическая папка.
    id: Uuid,                       // Письмо, к которому привязаны CID.
    mailbox: Option<Uuid>,          // Подтверждённый ящик или None для Workspace.
    source_html: String,            // Оригинал подготовленного HTML для повторной сверки.
    display_html: String,           // HTML с содержимым ссылок без адресов перехода.
    inline: Vec<Option<String>>,    // URN CID. None у пропуска в нумерации внешнего источника.
}

#[uniffi::export(async_runtime = "tokio")]
impl MailAttachmentRoute {
    /// Даёт текущую редакцию живого маршрута. None означает завершённый показ или вход.
    pub fn rich_revision(&self) -> Option<u64> {
        let services = self.profile.upgrade()?;
        let route = &self.route;
        with_current_revision(&services, route, |revision| revision).ok()
    }

    /// Читает безопасный HTML точного письма. Обычный текст остаётся в основной операции чтения.
    pub async fn load_rich_document(
        &self,
    ) -> Result<Option<Arc<MailRichDocument>>, AttachmentError> {
        let services = self
            .profile
            .upgrade()
            .ok_or(AttachmentError::StaleSession)?;
        let route = &self.route;
        let MailObject::Message { folder, id } = route.object else {
            return Err(AttachmentError::InvalidInput);
        };
        let revision = (*route.revisions.borrow()).ok_or(AttachmentError::StaleSession)?;
        let details = while_current(&services, route, revision, async {
            let details = services
                .mail
                .get_message(&route.owner, route.generation, id)
                .await?;
            if details.summary.folder_id != folder {
                return Err(AttachmentError::NotFound);
            }
            if *route
                .message_mailbox
                .get_or_init(|| details.summary.mailbox_id)
                != details.summary.mailbox_id
            {
                return Err(AttachmentError::StaleSession);
            }
            Ok(details)
        })
        .await?;
        with_access(&services, route, revision, || {
            MailRichDocument::from_details(&services, route, revision, details).map(Arc::new)
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl MailRichDocument {
    /// Возвращает HTML без активных переходов и без адресов изображений.
    pub fn safe_html(&self) -> Result<String, AttachmentError> {
        let (services, route) = self.context()?;
        with_access(&services, &route, self.revision, || {
            self.display_html.clone()
        })
    }

    /// Даёт индексы CID, которые можно подставить в шаблон локально.
    pub fn inline_image_indexes(&self) -> Result<Vec<u32>, AttachmentError> {
        let (services, route) = self.context()?;
        with_access(&services, &route, self.revision, || {
            self.inline
                .iter()
                .enumerate()
                .filter_map(|(index, source)| source.as_ref().map(|_| index as u32))
                .collect()
        })
    }

    /// Ждёт отзыва редакции, чтобы оболочка могла убрать уже показанные растры и HTML.
    pub async fn await_invalidated(&self) {
        let Ok((services, route)) = self.context() else {
            return;
        };
        let _ = while_current::<()>(&services, &route, self.revision, std::future::pending()).await;
    }

    /// Получает ровно один CID под действующей редакцией маршрута и общим бюджетом скачивания.
    pub async fn load_inline_raster(
        &self,
        index: u32,
    ) -> Result<MailInlineRaster, AttachmentError> {
        let (services, route) = self.context()?;
        let index = index as usize;
        let urn = self
            .inline
            .get(index)
            .and_then(Option::as_deref)
            .ok_or(AttachmentError::NotFound)?;
        let _permit = services
            .mail_downloads
            .try_acquire()
            .map_err(|_| AttachmentError::Busy)?;
        let raster = while_current(&services, &route, self.revision, async {
            services
                .mail
                .load_inline_raster(
                    &route.owner,
                    route.generation,
                    MailMessageLocation {
                        id: self.id,
                        folder: self.folder,
                        mailbox: self.mailbox,
                    },
                    MailInlineSource::Document {
                        index,
                        safe_html: &self.source_html,
                        urn,
                    },
                )
                .await
                .map_err(|error| match error {
                    MailInlineError::Mail(error) => AttachmentError::from(error),
                    MailInlineError::Unsupported => AttachmentError::InvalidInput,
                })
        })
        .await?;
        with_access(&services, &route, self.revision, || MailInlineRaster {
            content_type: raster.content_type,
            bytes: raster.file.bytes().to_vec(),
        })
    }
}

impl MailRichDocument {
    /// Запоминает оригинальную редакцию и отделяет CID от остальных плейсхолдеров.
    fn from_details(
        profile: &Arc<ProfileServices>,
        route: &Arc<MailRouteState>,
        revision: u64,
        details: MessageDetails,
    ) -> Option<Self> {
        let display_html = details.offline_html()?;
        Some(Self {
            profile: Arc::downgrade(profile),
            route: Arc::downgrade(route),
            revision,
            folder: details.summary.folder_id,
            id: details.summary.id,
            mailbox: details.summary.mailbox_id,
            source_html: details.safe_html?,
            display_html,
            inline: details
                .image_refs
                .into_iter()
                .map(|source| match source {
                    MailImageRef::Inline(urn) => Some(urn),
                    MailImageRef::Remote(_) => None,
                })
                .collect(),
        })
    }

    /// Возвращает живые владельцы документа и проверяет редакцию перед началом операции.
    fn context(&self) -> Result<(Arc<ProfileServices>, Arc<MailRouteState>), AttachmentError> {
        let profile = self
            .profile
            .upgrade()
            .ok_or(AttachmentError::StaleSession)?;
        let route = self.route.upgrade().ok_or(AttachmentError::StaleSession)?;
        with_access(&profile, &route, self.revision, || ())?;
        Ok((profile, route))
    }
}

/// Прерывает загрузку сразу при закрытии письма, профиля или выбранного входа.
async fn while_current<T>(
    profile: &ProfileServices,
    route: &MailRouteState,
    revision: u64,
    work: impl Future<Output = Result<T, AttachmentError>>,
) -> Result<T, AttachmentError> {
    let mut revisions = route.revisions.subscribe();
    let mut closed = profile.media_closed.subscribe();
    tokio::select! {
        biased;
        _ = revisions.wait_for(|current| *current != Some(revision)) => Err(AttachmentError::StaleSession),
        _ = closed.wait_for(|closed| *closed) => Err(AttachmentError::StaleSession),
        _ = attachment_session_revoked(profile, &route.owner, route.generation) => Err(AttachmentError::StaleSession),
        result = work => result,
    }
}

/// Удерживает последний допуск до копирования HTML или байтов через FFI.
fn with_access<T>(
    profile: &ProfileServices,
    route: &MailRouteState,
    revision: u64,
    publish: impl FnOnce() -> T,
) -> Result<T, AttachmentError> {
    with_current_revision(profile, route, |actual| {
        if actual == revision {
            Ok(publish())
        } else {
            Err(AttachmentError::StaleSession)
        }
    })?
}

/// Читает действующую редакцию под тем же допуском, что HTML и байты.
fn with_current_revision<T>(
    profile: &ProfileServices,
    route: &MailRouteState,
    publish: impl FnOnce(u64) -> T,
) -> Result<T, AttachmentError> {
    let revision = route.revisions.borrow();
    let closed = profile.media_closed.borrow();
    if *closed {
        return Err(AttachmentError::StaleSession);
    }
    let actual = (*revision).ok_or(AttachmentError::StaleSession)?;
    Ok(profile
        .auth
        .with_confirmed_generation(&route.owner, route.generation, || publish(actual))?)
}
