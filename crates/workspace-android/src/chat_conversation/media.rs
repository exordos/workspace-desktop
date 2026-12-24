//! Открывает прямые обычные вложения и передаёт загруженные файлы в очередь исходного разговора.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, Weak},
};

use tokio::sync::watch;
use uuid::Uuid;
use workspace_core::messenger::{
    files::{
        AttachmentUpload, AttachmentUploadControl, DiscardAttachmentError, UploadAttachmentError,
        UploadedAttachment,
    },
    references::media_references,
    send::CurrentPlainSendTarget,
};

use super::{ChatConversation, ChatTextDraft};
use crate::{
    attachments::{
        AttachmentError, AttachmentRouteAccess, AttachmentStaging, AttachmentStagingKind,
        ReadAttachment, WorkspaceAttachmentInfo, WorkspaceAttachmentPreview,
        WorkspaceAttachmentReader, attachment_content_type, attachment_name,
    },
    profile::ProfileServices,
    sections::{SectionWriteError, parse_resource},
};

/// Одно подтверждённое обычное вложение перед постановкой связанной строки в очередь.
#[derive(uniffi::Object)]
pub struct ChatUploadedAttachment {
    id: Uuid,                                  // UUID из квитанции Core.
    profile: Weak<ProfileServices>,            // Точный профиль, в котором файл получил ACL.
    route: watch::Receiver<bool>,              // Исходный открытый маршрут.
    target: CurrentPlainSendTarget,            // Точная тема редактора и версия её доступа.
    upload: Mutex<Option<UploadedAttachment>>, // None после передачи в очередь или отмены.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatUploadedAttachment {
    /// Возвращает стабильный номер файла для строки локального композера.
    pub fn attachment_id(&self) -> String {
        self.id.to_string()
    }

    /// Убирает подтверждённую загрузку, пока она ещё не была поставлена в очередь сообщения.
    pub async fn discard(&self) -> Result<(), AttachmentError> {
        let Some(upload) = self.upload.lock().unwrap().take() else {
            return Ok(());
        };
        let services = self
            .profile
            .upgrade()
            .ok_or(AttachmentError::StaleSession)?;
        if *services.media_closed.borrow() {
            return Err(AttachmentError::StaleSession);
        }
        services
            .source
            .discard_uploaded_attachment(&services.sync, upload)
            .await?;
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Возвращает метаданные прямых файлов открытого обычного сообщения из Core.
    pub async fn list_attachments(
        &self,
        message_id: String,
    ) -> Result<Vec<WorkspaceAttachmentInfo>, AttachmentError> {
        if self.media_access.is_none() {
            return Err(AttachmentError::Denied);
        }
        let (_, row) = self.message_action_target(&message_id).await?;
        Ok(attachment_rows(row.body.markdown().unwrap_or_default()))
    }

    /// Открывает пару сообщение/файл только при действующем допуске истории.
    pub async fn open_attachment(
        &self,
        message_id: String,
        attachment_id: String,
    ) -> Result<Arc<WorkspaceAttachmentReader>, AttachmentError> {
        self.open_scoped_attachment(message_id, attachment_id, false)
            .await
    }

    /// Открывает только поддерживаемый оригинал в пределах исходной карточки сообщения.
    pub async fn open_attachment_preview(
        &self,
        message_id: String,
        attachment_id: String,
    ) -> Result<Arc<WorkspaceAttachmentPreview>, AttachmentError> {
        WorkspaceAttachmentPreview::open(
            self.open_scoped_attachment(message_id, attachment_id, true)
                .await?,
        )
    }
}

impl ChatConversation {
    /// Сверяет ссылку в истории и отделяет серверный MIME от подсказки для экспорта.
    async fn open_scoped_attachment(
        &self,
        message_id: String,
        attachment_id: String,
        preview: bool,
    ) -> Result<Arc<WorkspaceAttachmentReader>, AttachmentError> {
        let services = self.services()?;
        let access = self.media_access.as_ref().ok_or(AttachmentError::Denied)?;
        let file_id = parse_resource(&attachment_id)?;
        let attachment_id = file_id.to_string();
        let (target, row) = self.message_action_target(&message_id).await?;
        let hinted = attachment_rows(row.body.markdown().unwrap_or_default())
            .into_iter()
            .find(|file| file.id == attachment_id)
            .ok_or(AttachmentError::NotFound)?;
        let mut closed = self.closed.subscribe();
        let file = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => return Err(AttachmentError::StaleSession),
            result = services.source.open_media(&services.sync, access, target.message_id, file_id) => result?,
        };
        self.services()?;
        let info = file
            .with_metadata(|meta| WorkspaceAttachmentInfo {
                id: hinted.id,
                name: meta
                    .name
                    .as_deref()
                    .map(attachment_name)
                    .unwrap_or(hinted.name),
                content_type: meta
                    .mime
                    .as_deref()
                    .and_then(attachment_content_type)
                    .or_else(|| if preview { None } else { hinted.content_type }),
                size_bytes: None,
            })
            .map_err(|_| AttachmentError::StaleSession)?;
        let size_bytes = Some(file.size().map_err(|_| AttachmentError::StaleSession)?);
        Ok(WorkspaceAttachmentReader::new(
            &services,
            self.owner.clone(),
            self.generation,
            WorkspaceAttachmentInfo { size_bytes, ..info },
            ReadAttachment::Chat(Box::new(file)),
            AttachmentRouteAccess::Chat(closed),
        ))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Загружает один подготовленный файл для текущей обычной темы.
    pub async fn upload_attachment(
        &self,
        staged: Arc<AttachmentStaging>,
    ) -> Result<Arc<ChatUploadedAttachment>, AttachmentError> {
        let services = self.services()?;
        let target = self.current_file_destination(&services).await?;
        let mut staged = staged.take(
            &services,
            &self.owner,
            self.generation,
            AttachmentStagingKind::Chat,
        )?;
        let mut route = self.closed.subscribe();
        let mut closed = services.media_closed.subscribe();
        let upload = AttachmentUpload {
            name: staged.name.clone(),
            content_type: staged.content_type.clone().unwrap_or_default(),
            bytes: std::mem::take(&mut staged.bytes),
            dimensions: None,
        };
        let control = AttachmentUploadControl {
            cancel: Some(staged.canceled.clone()),
            progress: None,
        };
        let receipt = tokio::select! {
            biased;
            _ = route.wait_for(|closed| *closed) => return Err(AttachmentError::StaleSession),
            _ = closed.wait_for(|closed| *closed) => return Err(AttachmentError::StaleSession),
            receipt = services.source.upload_attachment_with_control(&services.sync, &self.owner, self.generation, target.history_scope(), upload, control) => receipt?,
        };
        if *staged.canceled.borrow() || self.services().is_err() || *services.media_closed.borrow()
        {
            let _ = services
                .source
                .discard_uploaded_attachment(&services.sync, receipt)
                .await;
            return Err(if *staged.canceled.borrow() {
                AttachmentError::Canceled
            } else {
                AttachmentError::StaleSession
            });
        }
        Ok(Arc::new(ChatUploadedAttachment {
            id: receipt.id(),
            profile: Arc::downgrade(&services),
            route,
            target,
            upload: Mutex::new(Some(receipt)),
        }))
    }

    /// Принимает все квитанции вместе с одним исходящим сообщением в исходной теме.
    pub async fn send_text_with_attachments(
        &self,
        text: String,
        files: Vec<Arc<ChatUploadedAttachment>>,
        previous_draft: Option<ChatTextDraft>,
    ) -> Result<String, AttachmentError> {
        if files.is_empty() {
            return Err(AttachmentError::InvalidInput);
        }
        let services = self.services()?;
        let target = self.current_file_destination(&services).await?;
        let state = self.state.lock().await;
        self.services()?;
        if !state
            .send_target
            .as_ref()
            .is_some_and(|expected| target.same_destination(expected))
        {
            return Err(AttachmentError::Conflict);
        }
        let route = self.closed.subscribe();
        let mut seen = HashSet::new();
        for file in &files {
            if !file.route.same_channel(&route)
                || !file.target.same_destination(&target)
                || !file.profile.ptr_eq(&Arc::downgrade(&services))
                || !seen.insert(file.id)
            {
                return Err(AttachmentError::Conflict);
            }
        }
        // Один маршрут сериализует отправки. Все квитанции остаются заняты до принятия строки Core.
        let mut uploads: Vec<_> = files
            .iter()
            .map(|file| file.upload.lock().unwrap())
            .collect();
        let mut parts = Vec::new();
        if !text.trim().is_empty() {
            parts.push(text.as_str());
        }
        for upload in &uploads {
            parts.push(&upload.as_ref().ok_or(AttachmentError::Conflict)?.markdown);
        }
        let previous = previous_draft
            .as_ref()
            .map(|draft| {
                draft
                    .revision()
                    .map(|version| (version, draft.text.as_str()))
            })
            .transpose()?;
        // Закрытие профиля и разговора ждёт короткую запись очереди или выигрывает до неё.
        let profile_open = services.media_closed.borrow();
        let route_open = self.closed.borrow();
        if *profile_open || *route_open {
            return Err(AttachmentError::StaleSession);
        }
        let result = services
            .sync
            .prepare_current_plain_send_with_draft(&target, parts.join("\n\n"), previous)
            .map_err(SectionWriteError::from)?;
        for upload in &mut uploads {
            upload.take();
        }
        Ok(result.public_id.to_string())
    }
}

impl ChatConversation {
    /// Повторно разрешает точную тему, сохраняя новую цель на следующий запрос.
    async fn current_file_destination(
        &self,
        services: &Arc<ProfileServices>,
    ) -> Result<CurrentPlainSendTarget, AttachmentError> {
        let mut state = self.state.lock().await;
        let expected = state.send_target.as_ref().ok_or(AttachmentError::Denied)?;
        let target = services
            .source
            .resolve_current_plain_send(&services.sync, &self.owner, self.generation, self.scope)
            .await
            .map_err(SectionWriteError::from)?;
        self.services()?;
        if !target.same_destination(expected) {
            state.send_target = Some(target);
            self.publish_change();
            return Err(AttachmentError::Conflict);
        }
        Ok(target)
    }
}

/// Использует прямые ссылки Core и убирает дубли одной и той же карточки.
fn attachment_rows(markdown: &str) -> Vec<WorkspaceAttachmentInfo> {
    project_attachments(Some(markdown.to_owned()), true).1
}

/// Отделяет прямые файловые ссылки от показываемого текста.
pub(super) fn project_attachments(
    body: Option<String>,
    enabled: bool,
) -> (Option<String>, Vec<WorkspaceAttachmentInfo>) {
    let Some(markdown) = body.as_deref().filter(|_| enabled) else {
        return (body, Vec::new());
    };
    let references = media_references(markdown);
    if references.is_empty() {
        return (body, Vec::new());
    }
    let mut ids = HashSet::new();
    let mut entries = Vec::new();
    let mut text = String::new();
    let mut offset = 0;
    for reference in references
        .into_iter()
        .filter(|reference| !reference.file_id.is_nil())
    {
        text.push_str(&markdown[offset..reference.range.start]);
        offset = reference.range.end;
        if ids.insert(reference.file_id) {
            entries.push(WorkspaceAttachmentInfo {
                id: reference.file_id.to_string(),
                name: attachment_name(reference.name.as_deref().unwrap_or(&reference.label)),
                content_type: reference
                    .metadata
                    .content_type
                    .as_deref()
                    .and_then(attachment_content_type),
                size_bytes: reference.metadata.size_bytes,
            });
        }
    }
    text.push_str(&markdown[offset..]);
    (
        Some(text.trim_end_matches(['\r', '\n']).to_owned()),
        entries,
    )
}

impl From<UploadAttachmentError> for AttachmentError {
    /// Переносит проверенные причины отмены, отказа, размера и неопределённой записи Core.
    fn from(error: UploadAttachmentError) -> Self {
        match error {
            UploadAttachmentError::Session(error) => error.into(),
            UploadAttachmentError::Destination(error) => SectionWriteError::from(error).into(),
            UploadAttachmentError::Empty | UploadAttachmentError::InvalidInput => {
                Self::InvalidInput
            }
            UploadAttachmentError::TooLarge => Self::TooLarge,
            UploadAttachmentError::Rejected(401 | 403) | UploadAttachmentError::Encryption(_) => {
                Self::Denied
            }
            UploadAttachmentError::Canceled => Self::Canceled,
            UploadAttachmentError::Unknown => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}

impl From<DiscardAttachmentError> for AttachmentError {
    /// Не выдаёт код необработанного HTTP или данные загрузки в UI.
    fn from(error: DiscardAttachmentError) -> Self {
        match error {
            DiscardAttachmentError::Session(error) => error.into(),
            DiscardAttachmentError::Rejected(401 | 403) => Self::Denied,
            DiscardAttachmentError::Unknown => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}
