//! Подключает к Android сверяемые команды письма и отдельную очередь исходящих Core.

use std::sync::Arc;

use workspace_core::{
    context::SessionGeneration,
    mail::{
        CreateFolder, MailError, MailResource, MessageAction, MessageDetails, can_move_message,
    },
};

use super::{
    MailFolderEntry, MailFolderPage, MailMessageEntry, MailPageCursor, PAGE_SIZE, folder_row,
    message_row,
};
use crate::{
    profile::{ProfileServices, WorkspaceProfile},
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Целевое действие над полученным письмом или подтверждённым исходящим.
#[derive(uniffi::Enum)]
pub enum MailMessageAction {
    Read { read: bool },        // True отмечает письмо прочитанным.
    Star { starred: bool },     // True добавляет письмо в избранное.
    Move { folder_id: String }, // UUID физической папки назначения того же ящика.
    Trash,                      // Перемещает письмо из исходной папки в корзину.
    Restore,                    // Возвращает письмо из исходной корзины.
}

/// Доступный внешний ящик для чтения уже принятых исходящих писем.
#[derive(uniffi::Record)]
pub struct MailOutgoingMailboxEntry {
    pub mailbox_id: String, // UUID внешнего ящика для серверной выборки исходящих.
    pub address: Option<String>, // Подтверждённый адрес, если сервер его раскрыл.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Создаёт папку с UUID попытки и возвращает подтверждённую запись исходного ящика.
    pub async fn create_mail_folder(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        mailbox_id: Option<String>,
        name: String,
    ) -> Result<MailFolderEntry, SectionWriteError> {
        let services = self.services()?;
        let folder = CreateFolder {
            id: parse_resource(&folder_id)?,
            mailbox_id: mailbox_id.as_deref().map(parse_resource).transpose()?,
            name,
        };
        let row = services
            .mail
            .create_folder(&owner.into(), SessionGeneration(generation), &folder)
            .await?;
        self.services()?;
        Ok(folder_row(row))
    }

    /// Читает ящики, доступные владельцу, включая отключённые ящики с сохранённой очередью.
    pub async fn load_mail_outgoing_mailboxes(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MailOutgoingMailboxEntry>, SectionReadError> {
        let services = self.services()?;
        let rows = services
            .mail
            .list_mailboxes(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(rows
            .into_iter()
            .map(|mailbox| MailOutgoingMailboxEntry {
                mailbox_id: mailbox.id.to_string(),
                address: mailbox.address,
            })
            .collect())
    }

    /// Продолжает выборку ожидающих и неотправленных писем выбранного внешнего ящика.
    pub async fn load_mail_outgoing(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox_id: String,
        cursor: Option<Arc<MailPageCursor>>,
    ) -> Result<MailFolderPage, SectionReadError> {
        let services = self.services()?;
        let mailbox = parse_resource(&mailbox_id)?;
        let page = services
            .mail
            .list_outgoing_messages(
                &owner.into(),
                SessionGeneration(generation),
                mailbox,
                PAGE_SIZE,
                cursor.as_ref().map(|cursor| &cursor.0),
            )
            .await?;
        self.services()?;
        Ok(MailFolderPage {
            rows: page.messages.into_iter().map(message_row).collect(),
            next: page.next.map(|next| Arc::new(MailPageCursor(next))),
        })
    }

    /// Читает возможные назначения переноса по точному письму и правилам Core.
    pub async fn load_mail_move_targets(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
    ) -> Result<Vec<MailFolderEntry>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let message =
            load_scoped_message(&services, &owner, generation, &folder_id, &message_id).await?;
        let folders = services.mail.list_folders(&owner, generation).await?;
        self.services()?;
        Ok(folders
            .into_iter()
            .filter(|folder| can_move_message(&message.summary, folder))
            .map(folder_row)
            .collect())
    }

    /// Применяет команду к письму исходной карточки и возвращает подтверждённую сводку.
    pub async fn apply_mail_message_action(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
        action: MailMessageAction,
    ) -> Result<MailMessageEntry, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let message = parse_resource(&message_id)?;
        let source = parse_resource(&folder_id)?;
        let action = match action {
            MailMessageAction::Read { read } => MessageAction::Read(read),
            MailMessageAction::Star { starred } => MessageAction::Star(starred),
            MailMessageAction::Move { folder_id } => {
                MessageAction::Move(parse_resource(&folder_id)?)
            }
            MailMessageAction::Trash => MessageAction::Trash(source),
            MailMessageAction::Restore => MessageAction::Restore(source),
        };
        let changes_location = matches!(
            action,
            MessageAction::Move(_) | MessageAction::Trash(_) | MessageAction::Restore(_)
        );
        let result = services
            .mail
            .change_message_from_folder(&owner, generation, message, source, action)
            .await;
        if changes_location
            && matches!(
                result,
                Ok(_) | Err(MailError::UnknownWrite | MailError::Conflict | MailError::NotFound)
            )
        {
            services.mail_attachment_routes.changed(
                &owner,
                generation,
                MailResource::Message,
                message,
            );
        }
        self.services()?;
        Ok(message_row(result?.summary))
    }
}

/// Подтверждает принадлежность письма исходной карточке того же входа.
async fn load_scoped_message(
    services: &ProfileServices,
    owner: &workspace_core::context::OwnerContext,
    generation: SessionGeneration,
    folder_id: &str,
    message_id: &str,
) -> Result<MessageDetails, SectionReadError> {
    let folder = parse_resource(folder_id)?;
    let message = services
        .mail
        .get_message(owner, generation, parse_resource(message_id)?)
        .await?;
    if message.summary.folder_id != folder {
        return Err(SectionReadError::NotFound);
    }
    Ok(message)
}
