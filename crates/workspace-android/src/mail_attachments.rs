//! Ограничивает операции с файлами точным письмом или подтверждённой редакцией черновика.

use std::sync::Arc;

use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    mail::{MailAttachment, MailDraft, MailError, MailResource, MessageSummary},
};

use crate::{
    attachments::{
        AttachmentError, AttachmentStaging, AttachmentStagingKind, WorkspaceAttachmentInfo,
        attachment_content_type, attachment_name, attachment_session_revoked,
    },
    mail_compose::{MailDraftReference, is_editable},
    mail_recovery::ensure_draft_not_pending,
    profile::{ProfileServices, WorkspaceProfile},
    sections::parse_resource,
    session::OwnerContext,
};

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает метаданные только для ссылок полученного письма в открытой папке.
    pub async fn list_mail_message_attachments(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
    ) -> Result<Vec<WorkspaceAttachmentInfo>, AttachmentError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let message = load_message(
            &services,
            &owner,
            generation,
            parse_resource(&folder_id)?,
            parse_resource(&message_id)?,
        )
        .await?;
        let result = read_metadata(&services, &owner, generation, &message.attachment_urns).await?;
        self.services()?;
        Ok(result)
    }

    /// Читает метаданные файлов из текущего серверного черновика, включая режим чтения.
    pub async fn list_mail_draft_attachments(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: Option<String>,
        folder_id: String,
        draft_id: String,
    ) -> Result<Vec<WorkspaceAttachmentInfo>, AttachmentError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let mailbox = mailbox_id.as_deref().map(parse_resource).transpose()?;
        let folder = parse_resource(&folder_id)?;
        let id = parse_resource(&draft_id)?;
        let draft = load_draft(&services, &owner, generation, mailbox, folder, id).await?;
        let result =
            read_metadata(&services, &owner, generation, &draft.fields.attachment_urns).await?;
        self.services()?;
        Ok(result)
    }

    /// Загружает выбранный файл и сохраняет новую редакцию того же черновика.
    pub async fn add_mail_draft_attachment(
        &self,
        owner: OwnerContext,
        generation: u64,
        reference: Arc<MailDraftReference>,
        staged: Arc<AttachmentStaging>,
    ) -> Result<Arc<MailDraftReference>, AttachmentError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let draft = checked_for_editing(&services, &owner, generation, &reference).await?;
        let mut staged = staged.take(&services, &owner, generation, AttachmentStagingKind::Mail)?;
        let mut closed = services.media_closed.subscribe();
        let upload = tokio::select! {
            biased;
            _ = staged.canceled.wait_for(|canceled| *canceled) => return Err(AttachmentError::Canceled),
            _ = closed.wait_for(|closed| *closed) => return Err(AttachmentError::StaleSession),
            _ = attachment_session_revoked(&services, &owner, generation) => return Err(AttachmentError::StaleSession),
            upload = services.mail.upload_attachment(&owner, generation, staged.name.clone(), std::mem::take(&mut staged.bytes)) => upload?,
        };
        self.services()?;
        if *staged.canceled.borrow() {
            return Err(AttachmentError::Canceled);
        }
        ensure_draft_not_pending(&services, &owner, generation, draft.id)?;
        let mut fields = draft.fields.clone();
        fields.attachment_urns.push(upload.urn);
        let draft = services
            .mail
            .update_draft(&owner, generation, draft.id, &draft.fields, &fields)
            .await?;
        services
            .mail_attachment_routes
            .changed(&owner, generation, MailResource::Draft, draft.id);
        self.services()?;
        Ok(MailDraftReference::new(&services, owner, generation, draft))
    }

    /// Убирает только известную ссылку из точной редакции черновика.
    pub async fn remove_mail_draft_attachment(
        &self,
        owner: OwnerContext,
        generation: u64,
        reference: Arc<MailDraftReference>,
        attachment_id: String,
    ) -> Result<Arc<MailDraftReference>, AttachmentError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let draft = checked_for_editing(&services, &owner, generation, &reference).await?;
        require_urn(&draft.fields.attachment_urns, &attachment_id)?;
        let mut fields = draft.fields.clone();
        fields.attachment_urns.retain(|urn| urn != &attachment_id);
        let updated = services
            .mail
            .update_draft(&owner, generation, draft.id, &draft.fields, &fields)
            .await;
        if matches!(
            updated,
            Ok(_) | Err(MailError::UnknownWrite | MailError::Conflict | MailError::NotFound)
        ) {
            services.mail_attachment_routes.changed(
                &owner,
                generation,
                MailResource::Draft,
                draft.id,
            );
        }
        let draft = updated?;
        self.services()?;
        Ok(MailDraftReference::new(&services, owner, generation, draft))
    }
}

/// Читает ящик и ссылки только из письма, подтверждённого для исходной папки.
pub(crate) async fn load_message(
    services: &ProfileServices,
    owner: &CoreOwner,
    generation: SessionGeneration,
    folder: Uuid,
    message: Uuid,
) -> Result<MessageSummary, AttachmentError> {
    let details = services
        .mail
        .get_message(owner, generation, message)
        .await?;
    if details.summary.folder_id != folder {
        return Err(AttachmentError::NotFound);
    }
    Ok(details.summary)
}

/// Перечитывает черновик через его endpoint и подтверждает всю область.
pub(crate) async fn load_draft(
    services: &ProfileServices,
    owner: &CoreOwner,
    generation: SessionGeneration,
    mailbox: Option<Uuid>,
    folder: Uuid,
    id: Uuid,
) -> Result<MailDraft, AttachmentError> {
    let draft = services.mail.get_draft(owner, generation, id).await?;
    if draft.mailbox_id != mailbox || draft.folder_id != folder {
        return Err(AttachmentError::NotFound);
    }
    Ok(draft)
}

/// Подтверждает возможность изменить именно ту редакцию, которую открыл пользователь.
async fn checked_for_editing(
    services: &Arc<ProfileServices>,
    owner: &CoreOwner,
    generation: SessionGeneration,
    reference: &MailDraftReference,
) -> Result<MailDraft, AttachmentError> {
    reference.validate(services, owner, generation)?;
    ensure_draft_not_pending(services, owner, generation, reference.draft.id)?;
    let draft = services
        .mail
        .get_draft(owner, generation, reference.draft.id)
        .await?;
    if draft != reference.draft {
        return Err(AttachmentError::Conflict);
    }
    let mailbox = draft.mailbox_id.ok_or(AttachmentError::Denied)?;
    if !is_editable(&draft)
        || !services
            .mail
            .can_send_from_draft(owner, generation, mailbox)
            .await?
    {
        return Err(AttachmentError::Denied);
    }
    Ok(draft)
}

/// Возвращает свойства ссылок, для которых файловый API подтвердил доступ.
async fn read_metadata(
    services: &ProfileServices,
    owner: &CoreOwner,
    generation: SessionGeneration,
    urns: &[String],
) -> Result<Vec<WorkspaceAttachmentInfo>, AttachmentError> {
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for urn in urns.iter().filter(|urn| seen.insert(urn.as_str())) {
        match services
            .mail
            .attachment_metadata(owner, generation, urn)
            .await
        {
            Ok(meta) => entries.push(attachment_info(&meta)),
            Err(MailError::NotFound | MailError::Forbidden | MailError::Validation) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(entries)
}

/// Проверяет прямую принадлежность ссылки перед запросом файлового API.
pub(crate) fn require_urn(urns: &[String], id: &str) -> Result<(), AttachmentError> {
    if urns.iter().any(|urn| urn == id) {
        Ok(())
    } else {
        Err(AttachmentError::NotFound)
    }
}

/// Переносит проверенные сервером реквизиты без назначения файлового пути.
pub(crate) fn attachment_info(meta: &MailAttachment) -> WorkspaceAttachmentInfo {
    WorkspaceAttachmentInfo {
        id: meta.urn.clone(),
        name: attachment_name(&meta.name),
        content_type: attachment_content_type(&meta.content_type),
        size_bytes: Some(meta.size_bytes),
    }
}
