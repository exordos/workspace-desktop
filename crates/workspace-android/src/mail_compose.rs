//! Передаёт Kotlin команды обычного письма, ответа, пересылки и подтверждённой отправки.

use std::sync::{Arc, Weak};

use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    mail::{DraftBody, DraftFields, MailDraft, MailError, MailResource, MessageAction, ReplyMode},
};

use crate::{
    mail::MailMessageContent,
    mail_recovery::ensure_draft_not_pending,
    profile::{ProfileServices, WorkspaceProfile},
    sections::{SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Почтовый ящик, для которого Core подтвердил отправку и папку черновиков.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailSenderEntry {
    pub mailbox_id: String,       // UUID внешнего ящика.
    pub drafts_folder_id: String, // UUID папки черновиков этого ящика.
    pub address: String,          // Адрес отправителя.
}

/// Вид подготовки письма из открытой карточки.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum MailReplyMode {
    Reply,    // Ответ отправителю.
    ReplyAll, // Ответ видимым получателям.
    Forward,  // Пересылка с пустыми адресатами.
}

/// Поля обычного письма для сохранения одной редакции из Android.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailComposeFields {
    pub to_addresses: Vec<String>,   // Основные получатели.
    pub cc_addresses: Vec<String>,   // Получатели открытой копии.
    pub bcc_addresses: Vec<String>,  // Получатели скрытой копии.
    pub subject: String,             // Тема письма.
    pub body: String,                // Обычное текстовое содержимое.
    pub reply_to_id: Option<String>, // Подтверждённый UUID исходного письма для ответа.
}

/// Сообщает, заполнены ли адресаты и тело в нативном редакторе обычного письма.
#[uniffi::export]
pub fn mail_draft_has_sendable_content(addresses: Vec<String>, body: String) -> bool {
    DraftFields::has_sendable_content(addresses.iter().map(String::as_str), &body, None)
}

/// Версия черновика, сохранённая для точного владельца и поколения в этом профиле.
#[derive(uniffi::Object)]
pub struct MailDraftReference {
    profile: Weak<ProfileServices>, // Ссылка от другого экземпляра профиля недействительна.
    owner: CoreOwner,               // Владелец и проект исходной записи.
    generation: SessionGeneration,  // Поколение, которое сохранило эту версию.
    pub(crate) draft: MailDraft,    // Поля, подтверждённые сервером после сохранения.
}

impl MailDraftReference {
    /// Привязывает подтверждённую редакцию к одному экземпляру профиля и входа.
    pub(crate) fn new(
        profile: &Arc<ProfileServices>,
        owner: CoreOwner,
        generation: SessionGeneration,
        draft: MailDraft,
    ) -> Arc<Self> {
        Arc::new(Self {
            profile: Arc::downgrade(profile),
            owner,
            generation,
            draft,
        })
    }

    /// Подтверждает принадлежность исходного черновика тому же профилю и входу.
    pub(crate) fn validate(
        &self,
        profile: &Arc<ProfileServices>,
        owner: &CoreOwner,
        generation: SessionGeneration,
    ) -> Result<(), SectionWriteError> {
        if !self.profile.ptr_eq(&Arc::downgrade(profile))
            || &self.owner != owner
            || self.generation != generation
        {
            return Err(SectionWriteError::StaleSession);
        }
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Возвращает готовые к отправке ящики с папкой черновиков.
    pub async fn load_mail_senders(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MailSenderEntry>, SectionWriteError> {
        let services = self.services()?;
        let senders = services
            .mail
            .compose_senders(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(senders
            .into_iter()
            .map(|sender| MailSenderEntry {
                mailbox_id: sender.mailbox_id.to_string(),
                drafts_folder_id: sender.drafts_folder_id.to_string(),
                address: sender.address,
            })
            .collect())
    }

    /// Перечитывает письмо в той же папке и передаёт формирование ответа Core.
    pub async fn prepare_mail_reply(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
        mailbox_id: String,
        mode: MailReplyMode,
    ) -> Result<MailComposeFields, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let folder = parse_resource(&folder_id)?;
        let message = parse_resource(&message_id)?;
        let mailbox = parse_resource(&mailbox_id)?;
        let source = services
            .mail
            .get_message(&owner, generation, message)
            .await?;
        if source.summary.folder_id != folder {
            return Err(SectionWriteError::NotFound);
        }
        let mode = match mode {
            MailReplyMode::Reply => ReplyMode::Reply,
            MailReplyMode::ReplyAll => ReplyMode::ReplyAll,
            MailReplyMode::Forward => ReplyMode::Forward,
        };
        let fields = services
            .mail
            .prepare_reply(&owner, generation, &source, mailbox, mode)
            .await?;
        self.services()?;
        Ok(fields.into())
    }

    /// Создаёт черновик с устойчивым UUID, выбранным для открытой формы.
    pub async fn create_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        id: String,
        folder_id: String,
        fields: MailComposeFields,
    ) -> Result<Arc<MailDraftReference>, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let fields = fields.into_fields()?;
        let id = parse_resource(&id)?;
        ensure_draft_not_pending(&services, &owner, generation, id)?;
        let draft = services
            .mail
            .create_draft(&owner, generation, id, parse_resource(&folder_id)?, &fields)
            .await?;
        self.services()?;
        Ok(MailDraftReference::new(&services, owner, generation, draft))
    }

    /// Сохраняет новые поля после сверки с ранее подтверждённой редакцией.
    pub async fn update_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        reference: Arc<MailDraftReference>,
        fields: MailComposeFields,
    ) -> Result<Arc<MailDraftReference>, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        reference.validate(&services, &owner, generation)?;
        ensure_draft_not_pending(&services, &owner, generation, reference.draft.id)?;
        let mut fields = fields.into_fields()?;
        fields
            .attachment_urns
            .clone_from(&reference.draft.fields.attachment_urns);
        let draft = services
            .mail
            .update_draft(
                &owner,
                generation,
                reference.draft.id,
                &reference.draft.fields,
                &fields,
            )
            .await?;
        self.services()?;
        Ok(MailDraftReference::new(&services, owner, generation, draft))
    }

    /// Отправляет подтверждённую редакцию. При повторе Core сверяет прежнюю попытку по UUID.
    pub async fn send_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        reference: Arc<MailDraftReference>,
    ) -> Result<MailMessageContent, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        reference.validate(&services, &owner, generation)?;
        let draft = &reference.draft;
        let mailbox = draft.mailbox_id.ok_or(SectionWriteError::Denied)?;
        let details = services
            .mail
            .send_draft_guarded(
                &owner,
                generation,
                draft.id,
                &draft.fields,
                &services.storage,
                mailbox,
            )
            .await;
        if matches!(
            &details,
            Ok(_) | Err(MailError::UnknownWrite | MailError::Conflict | MailError::NotFound)
        ) {
            services.mail_attachment_routes.changed(
                &owner,
                generation,
                MailResource::Draft,
                draft.id,
            );
        }
        let details = details?;
        self.services()?;
        Ok(details.into())
    }

    /// Отмечает письмо прочитанным после успешного открытия карточки.
    pub async fn mark_mail_read(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
    ) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let folder = parse_resource(&folder_id)?;
        let message = parse_resource(&message_id)?;
        services
            .mail
            .change_message_from_folder(
                &owner,
                generation,
                message,
                folder,
                MessageAction::Read(true),
            )
            .await?;
        self.services()?;
        Ok(())
    }
}

/// Разрешает открытие черновика без риска потерять HTML или вложения при сохранении.
pub(crate) fn is_editable(draft: &MailDraft) -> bool {
    draft.fields.body.html.is_none()
}

impl From<DraftFields> for MailComposeFields {
    /// Переносит текстовые поля и привязку ответа из проверенного черновика.
    fn from(fields: DraftFields) -> Self {
        Self {
            to_addresses: fields.to_addresses,
            cc_addresses: fields.cc_addresses,
            bcc_addresses: fields.bcc_addresses,
            subject: fields.subject,
            body: fields.body.text,
            reply_to_id: fields.reply_to_id.map(|id| id.to_string()),
        }
    }
}

impl MailComposeFields {
    /// Готовит поля обычного текста и проверяет ссылку на исходное письмо.
    fn into_fields(self) -> Result<DraftFields, SectionWriteError> {
        Ok(DraftFields {
            to_addresses: self.to_addresses,
            cc_addresses: self.cc_addresses,
            bcc_addresses: self.bcc_addresses,
            subject: self.subject,
            body: DraftBody {
                text: self.body,
                html: None,
            },
            attachment_urns: Vec::new(),
            reply_to_id: self
                .reply_to_id
                .as_deref()
                .map(parse_resource)
                .transpose()?,
        })
    }
}

impl From<MailError> for SectionWriteError {
    /// Отдельно возвращает конфликт редакции и неопределённый результат отправки.
    fn from(error: MailError) -> Self {
        match error {
            MailError::Auth(error) => error.into(),
            MailError::Unauthorized | MailError::Forbidden => Self::Denied,
            MailError::NotFound => Self::NotFound,
            MailError::Validation | MailError::InvalidPageMarker => Self::InvalidInput,
            MailError::Conflict => Self::Conflict,
            MailError::UnknownWrite => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}
