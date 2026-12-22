//! Связывает почтовые черновики и исходящие с выбранным входом iOS.

use crate::mail::{MailSession, MobileMailError};
use std::num::NonZeroU32;
use uuid::Uuid;
use workspace_core::mail::{
    DeliveryStatus, DraftBody, DraftFields, MailClient, MailDraft, MailError,
};

/// Отправитель, для которого сервер разрешает отправку.
#[derive(uniffi::Record)]
pub struct MobileMailSender {
    pub id: String,      // UUID подключения.
    pub address: String, // Адрес отправителя.
}

/// Текстовые поля формы письма.
#[derive(Clone, uniffi::Record)]
pub struct MobileMailFields {
    pub to: Vec<String>,  // Основные адресаты.
    pub cc: Vec<String>,  // Открытая копия.
    pub bcc: Vec<String>, // Скрытая копия.
    pub subject: String,  // Тема.
    pub body: String,     // Обычный текст.
}

impl MobileMailFields {
    /// Передаёт текстовую форму общему почтовому клиенту.
    fn fields(&self) -> DraftFields {
        DraftFields {
            to_addresses: self.to.clone(),
            cc_addresses: self.cc.clone(),
            bcc_addresses: self.bcc.clone(),
            subject: self.subject.clone(),
            body: DraftBody {
                text: self.body.clone(),
                html: None,
            },
            ..Default::default()
        }
    }
}

/// Подтверждённый сервером черновик.
#[derive(uniffi::Record)]
pub struct MobileMailDraft {
    pub id: String,               // UUID сохраняется при отправке.
    pub mailbox: String,          // UUID отправителя.
    pub fields: MobileMailFields, // Редакция для сверки при отправке.
}

impl From<MailDraft> for MobileMailDraft {
    /// Переносит текстовую редакцию на границу Swift.
    fn from(draft: MailDraft) -> Self {
        Self {
            id: draft.id.to_string(),
            mailbox: draft
                .mailbox_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            fields: MobileMailFields {
                to: draft.fields.to_addresses,
                cc: draft.fields.cc_addresses,
                bcc: draft.fields.bcc_addresses,
                subject: draft.fields.subject,
                body: draft.fields.body.text,
            },
        }
    }
}

/// Исходящее письмо выбранного ящика.
#[derive(uniffi::Record)]
pub struct MobileOutgoingMail {
    pub id: String,              // UUID письма.
    pub subject: String,         // Тема.
    pub recipients: Vec<String>, // Адресаты.
    pub failed: bool,            // Сервер сообщил об ошибке доставки.
}

/// Страница исходящих с продолжением той же выборки.
#[derive(uniffi::Record)]
pub struct MobileOutgoingPage {
    pub rows: Vec<MobileOutgoingMail>, // Письма в очереди и с ошибкой.
    pub next: Option<std::sync::Arc<MobileOutgoingCursor>>, // Продолжение выборки.
}

/// Непрозрачный курсор одного ящика и входа.
#[derive(uniffi::Object)]
pub struct MobileOutgoingCursor {
    session: MailSession,                            // Владелец выборки.
    marker: workspace_core::mail::MessagePageMarker, // Маркер сервера.
}

impl MobileOutgoingCursor {
    /// Проверяет принадлежность курсора текущему входу.
    pub(crate) fn validate(&self, session: &MailSession) -> Result<(), MobileMailError> {
        if self.session.owner == session.owner
            && self.session.generation == session.generation
            && std::sync::Arc::ptr_eq(&self.session.profile, &session.profile)
        {
            Ok(())
        } else {
            Err(MobileMailError::StaleSession)
        }
    }
}

/// Читает страницу исходящих одного ящика.
pub(crate) async fn outgoing(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    cursor: Option<std::sync::Arc<MobileOutgoingCursor>>,
) -> Result<MobileOutgoingPage, MobileMailError> {
    let page = client
        .list_outgoing_messages(
            &session.owner,
            session.generation,
            mailbox,
            NonZeroU32::new(50).unwrap(),
            cursor.as_ref().map(|c| &c.marker),
        )
        .await?;
    let rows = page
        .messages
        .into_iter()
        .filter(|m| {
            matches!(
                m.delivery_status,
                DeliveryStatus::Queued | DeliveryStatus::Failed
            )
        })
        .map(|m| MobileOutgoingMail {
            id: m.id.to_string(),
            subject: m.subject,
            recipients: m.to_addresses,
            failed: m.delivery_status == DeliveryStatus::Failed,
        })
        .collect();
    let next = page
        .next
        .map(|marker| std::sync::Arc::new(MobileOutgoingCursor { session, marker }));
    Ok(MobileOutgoingPage { rows, next })
}

/// Сверяет результат прежней попытки по UUID, не вызывая повторную отправку.
pub(crate) async fn check_send(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    id: Uuid,
) -> Result<(), MobileMailError> {
    match client
        .get_message(&session.owner, session.generation, id)
        .await
    {
        Ok(message)
            if message.summary.mailbox_id == Some(mailbox)
                && matches!(
                    message.summary.delivery_status,
                    DeliveryStatus::Queued | DeliveryStatus::Sent
                ) =>
        {
            Ok(())
        }
        _ => Err(MobileMailError::Uncertain),
    }
}

/// Проверяет UUID из формы перед обращением к серверу.
pub(crate) fn id(value: &str) -> Result<Uuid, MobileMailError> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(MobileMailError::NotFound)
}

/// Сохраняет форму в папку черновиков выбранного ящика.
pub(crate) async fn save(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    draft_id: Uuid,
    fields: MobileMailFields,
    expected: Option<MobileMailFields>,
) -> Result<MobileMailDraft, MobileMailError> {
    let mailboxes = client
        .list_mailboxes(&session.owner, session.generation)
        .await?;
    if !mailboxes.iter().any(|m| m.id == mailbox && m.can_send()) {
        return Err(MobileMailError::Denied);
    }
    let draft = if let Some(expected) = expected {
        let current = client
            .get_draft(&session.owner, session.generation, draft_id)
            .await?;
        if current.mailbox_id != Some(mailbox) {
            return Err(MobileMailError::Denied);
        }
        client
            .update_draft(
                &session.owner,
                session.generation,
                draft_id,
                &expected.fields(),
                &fields.fields(),
            )
            .await?
    } else {
        let folders = client
            .list_folders(&session.owner, session.generation)
            .await?;
        let folder = folders
            .iter()
            .find(|f| {
                f.mailbox_id == Some(mailbox) && f.kind == workspace_core::mail::FolderKind::Drafts
            })
            .ok_or(MobileMailError::NotFound)?;
        client
            .create_draft(
                &session.owner,
                session.generation,
                draft_id,
                folder.id,
                &fields.fields(),
            )
            .await?
    };
    Ok(draft.into())
}

/// Отправляет подтверждённую редакцию выбранного ящика.
pub(crate) async fn send(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    draft: Uuid,
    fields: MobileMailFields,
    storage: &workspace_core::storage::Storage,
) -> Result<(), MobileMailError> {
    match client
        .get_draft(&session.owner, session.generation, draft)
        .await
    {
        Ok(current) if current.mailbox_id == Some(mailbox) => {}
        Ok(_) => return Err(MobileMailError::Denied),
        Err(MailError::NotFound) => {
            let message = client
                .get_message(&session.owner, session.generation, draft)
                .await?;
            if message.summary.mailbox_id == Some(mailbox)
                && matches!(
                    message.summary.delivery_status,
                    DeliveryStatus::Queued | DeliveryStatus::Sent
                )
            {
                return Ok(());
            }
            return Err(MobileMailError::Uncertain);
        }
        Err(error) => return Err(error.into()),
    }
    client
        .send_draft_guarded(
            &session.owner,
            session.generation,
            draft,
            &fields.fields(),
            storage,
            mailbox,
        )
        .await
        .map_err(|error| {
            if matches!(error, MailError::UnknownWrite) {
                MobileMailError::Uncertain
            } else {
                error.into()
            }
        })?;
    Ok(())
}

/// Читает подтверждённое письмо с ошибкой для создания рабочей копии.
pub(crate) async fn failed_copy(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    id: Uuid,
) -> Result<MobileMailFields, MobileMailError> {
    let message = client
        .get_message(&session.owner, session.generation, id)
        .await?;
    if message.summary.mailbox_id != Some(mailbox)
        || message.summary.delivery_status != DeliveryStatus::Failed
    {
        return Err(MobileMailError::Denied);
    }
    if message.has_html || !message.summary.attachment_urns.is_empty() {
        return Err(MobileMailError::Unsupported);
    }
    Ok(MobileMailFields {
        to: message.summary.to_addresses,
        cc: message.cc_addresses,
        bcc: message.bcc_addresses,
        subject: message.summary.subject,
        body: message.body,
    })
}

/// Страница черновиков выбранного ящика.
#[derive(uniffi::Record)]
pub struct MobileDraftPage {
    pub rows: Vec<MobileMailDraft>, // Сохранённые редакции.
    pub next: Option<std::sync::Arc<MobileDraftCursor>>, // Продолжение страницы.
}

/// Курсор черновиков с привязкой к входу и ящику.
#[derive(uniffi::Object)]
pub struct MobileDraftCursor {
    session: MailSession,                          // Владелец выборки.
    mailbox: Uuid,                                 // Выбранный ящик.
    marker: workspace_core::mail::DraftPageMarker, // Маркер сервера.
}

impl MobileDraftCursor {
    /// Проверяет владельца и ящик перед продолжением.
    pub(crate) fn validate(
        &self,
        session: &MailSession,
        mailbox: Uuid,
    ) -> Result<(), MobileMailError> {
        if self.mailbox != mailbox
            || self.session.owner != session.owner
            || self.session.generation != session.generation
            || !std::sync::Arc::ptr_eq(&self.session.profile, &session.profile)
        {
            return Err(MobileMailError::StaleSession);
        }
        Ok(())
    }
}

/// Читает сохранённые текстовые черновики выбранного ящика.
pub(crate) async fn drafts(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    cursor: Option<std::sync::Arc<MobileDraftCursor>>,
) -> Result<MobileDraftPage, MobileMailError> {
    let page = client
        .list_drafts(
            &session.owner,
            session.generation,
            workspace_core::mail::MessageScope::Mailbox(mailbox),
            NonZeroU32::new(50).unwrap(),
            cursor.as_ref().map(|c| &c.marker),
        )
        .await?;
    let rows = page
        .drafts
        .into_iter()
        .filter(|d| {
            d.mailbox_id == Some(mailbox)
                && d.fields.attachment_urns.is_empty()
                && d.fields.body.html.is_none()
                && d.fields.reply_to_id.is_none()
        })
        .map(Into::into)
        .collect();
    let next = page.next.map(|marker| {
        std::sync::Arc::new(MobileDraftCursor {
            session,
            mailbox,
            marker,
        })
    });
    Ok(MobileDraftPage { rows, next })
}
