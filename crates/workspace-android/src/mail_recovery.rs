//! Возвращает сохранённые почтовые черновики и сверяет прежние отправки после перезапуска.

use std::{num::NonZeroU32, sync::Arc};

use uuid::Uuid;
use workspace_core::{
    context::SessionGeneration,
    mail::{DraftPageMarker, MessageScope},
};

use crate::{
    mail::MailDelivery,
    mail_compose::{MailComposeFields, MailDraftReference, is_editable},
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Адрес незавершённой отправки текущего входа.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct PendingMailSend {
    pub mailbox_id: String, // Ящик, которым была начата отправка.
    pub draft_id: String,   // Прежний UUID черновика и исходящего письма.
}

/// Доступный для чтения ящик, где сервер показал папку черновиков.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailDraftMailboxEntry {
    pub mailbox_id: String,       // UUID для чтения серверных черновиков ящика.
    pub drafts_folder_id: String, // Подтверждённая папка черновиков этого ящика.
    pub title: String,            // Название папки, если адрес ящика недоступен.
    pub address: Option<String>,  // Адрес из настроек, если их разрешено читать.
    pub can_send: bool,           // Готовность к отправке на момент чтения списка.
}

/// Строка серверного списка черновиков одного ящика.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SavedMailDraftRow {
    pub id: String,         // UUID для восстановления редактора.
    pub mailbox_id: String, // Ящик этого черновика.
    pub folder_id: String,  // Папка черновиков.
    pub subject: String,    // Тема сохранённой редакции.
    pub updated_at: String, // Серверное время последнего сохранения.
    pub editable: bool,     // Обычное письмо без вложений, которое может открыть этот редактор.
}

/// Непрозрачное продолжение списка черновиков.
#[derive(uniffi::Object)]
pub struct SavedMailDraftCursor(DraftPageMarker); // Маркер Core для прежнего входа и ящика.

/// Страница сохранённых черновиков.
#[derive(uniffi::Record)]
pub struct SavedMailDraftPage {
    pub rows: Vec<SavedMailDraftRow>, // Строки в порядке сервера.
    pub next: Option<Arc<SavedMailDraftCursor>>, // None на последней странице.
}

/// Восстановленная редакция, которой можно продолжить пользоваться в новом входе.
#[derive(uniffi::Record)]
pub struct SavedMailDraft {
    pub id: String,                 // Тот же UUID, с которым запись сохранена.
    pub mailbox_id: Option<String>, // Ящик черновика, None для почты Workspace.
    pub folder_id: String,          // Папка черновиков.
    pub fields: MailComposeFields,  // Поля обычного письма из сохранённой редакции.
    pub attachment_count: u64,      // Количество вложений в исходном черновике.
    pub has_rich_body: bool,        // У исходного черновика есть оригинальная HTML-часть.
    pub can_send: bool, // Готовность режима редактирования и отправки подтверждена сервером.
    pub reference: Option<Arc<MailDraftReference>>, // Ссылка для записи, None при доступе на чтение.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Возвращает ящики для списка черновиков, даже когда отправка пока недоступна.
    pub async fn load_mail_draft_mailboxes(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MailDraftMailboxEntry>, SectionReadError> {
        let services = self.services()?;
        let mailboxes = services
            .mail
            .list_draft_mailboxes(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(mailboxes
            .into_iter()
            .map(|mailbox| MailDraftMailboxEntry {
                mailbox_id: mailbox.mailbox_id.to_string(),
                drafts_folder_id: mailbox.drafts_folder_id.to_string(),
                title: mailbox.title,
                address: mailbox.address,
                can_send: mailbox.can_send,
            })
            .collect())
    }

    /// Читает незавершённые отправки SQLite текущего владельца после входа или перезапуска.
    pub async fn list_pending_mail_sends(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<PendingMailSend>, SectionWriteError> {
        let services = self.services()?;
        let sends = services.mail.list_pending_sends(
            &owner.into(),
            SessionGeneration(generation),
            &services.storage,
        )?;
        self.services()?;
        Ok(sends
            .into_iter()
            .map(|send| PendingMailSend {
                mailbox_id: send.mailbox_id.to_string(),
                draft_id: send.draft_id.to_string(),
            })
            .collect())
    }

    /// Читает итог отправки по прежнему UUID, не повторяя команду отправки.
    pub async fn check_guarded_mail_send(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: String,
        draft_id: String,
    ) -> Result<MailDelivery, SectionWriteError> {
        let services = self.services()?;
        let delivery = services
            .mail
            .check_guarded_send(
                &owner.into(),
                SessionGeneration(generation),
                &services.storage,
                parse_resource(&mailbox_id)?,
                parse_resource(&draft_id)?,
            )
            .await?;
        self.services()?;
        Ok(delivery.into())
    }

    /// Читает страницу черновиков и помечает записи, которые нельзя вернуть в простой редактор.
    pub async fn list_saved_mail_drafts(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: String,
        cursor: Option<Arc<SavedMailDraftCursor>>,
    ) -> Result<SavedMailDraftPage, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let mailbox = parse_resource(&mailbox_id)?;
        let page = services
            .mail
            .list_drafts(
                &owner,
                generation,
                MessageScope::Mailbox(mailbox),
                NonZeroU32::new(50).unwrap(),
                cursor.as_ref().map(|cursor| &cursor.0),
            )
            .await?;
        let pending = services
            .mail
            .list_pending_sends(&owner, generation, &services.storage)?;
        self.services()?;
        Ok(SavedMailDraftPage {
            rows: page
                .drafts
                .into_iter()
                .map(|draft| {
                    let editable = is_editable(&draft)
                        && !pending.iter().any(|send| send.draft_id == draft.id);
                    SavedMailDraftRow {
                        id: draft.id.to_string(),
                        mailbox_id: mailbox_id.clone(),
                        folder_id: draft.folder_id.to_string(),
                        subject: draft.fields.subject,
                        updated_at: draft.updated_at,
                        editable,
                    }
                })
                .collect(),
            next: page.next.map(|next| Arc::new(SavedMailDraftCursor(next))),
        })
    }

    /// Перечитывает сохранённый черновик, проверяет доступность редактора и оставляет режим чтения при отказе.
    pub async fn reopen_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: Option<String>,
        draft_id: String,
    ) -> Result<SavedMailDraft, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let mailbox = mailbox_id.as_deref().map(parse_resource).transpose()?;
        let id = parse_resource(&draft_id)?;
        let draft = services.mail.get_draft(&owner, generation, id).await?;
        if draft.mailbox_id != mailbox {
            return Err(SectionWriteError::NotFound);
        }
        let can_send = if let Some(mailbox) = mailbox.filter(|_| is_editable(&draft)) {
            services
                .mail
                .can_send_from_draft(&owner, generation, mailbox)
                .await?
                && !draft_is_pending(&services, &owner, generation, id)?
        } else {
            false
        };
        self.services()?;
        let mut fields = MailComposeFields::from(draft.fields.clone());
        fields.body = draft.fields.body.editable_text().into_owned();
        let attachment_count = draft.fields.attachment_urns.len() as u64;
        let has_rich_body = draft.fields.body.html.is_some();
        let folder_id = draft.folder_id.to_string();
        Ok(SavedMailDraft {
            id: draft_id,
            mailbox_id,
            folder_id,
            fields,
            attachment_count,
            has_rich_body,
            can_send,
            reference: can_send
                .then(|| MailDraftReference::new(&services, owner, generation, draft)),
        })
    }
}

/// Запрещает повторное редактирование UUID, пока исход отправки остаётся неизвестным.
pub(crate) fn ensure_draft_not_pending(
    services: &crate::profile::ProfileServices,
    owner: &workspace_core::context::OwnerContext,
    generation: SessionGeneration,
    id: Uuid,
) -> Result<(), SectionWriteError> {
    if draft_is_pending(services, owner, generation, id)? {
        return Err(SectionWriteError::UnknownOutcome);
    }
    Ok(())
}

/// Проверяет, осталась ли у UUID команда с неизвестным результатом.
fn draft_is_pending(
    services: &crate::profile::ProfileServices,
    owner: &workspace_core::context::OwnerContext,
    generation: SessionGeneration,
    id: Uuid,
) -> Result<bool, SectionWriteError> {
    let reservations = services
        .mail
        .list_pending_sends(owner, generation, &services.storage)?;
    Ok(reservations.iter().any(|send| send.draft_id == id))
}
