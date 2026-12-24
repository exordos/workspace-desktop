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

/// Поля письма с вложениями и ссылкой на исходное письмо.
#[derive(Clone, uniffi::Record)]
pub struct MobileMailComposeFields {
    pub text: MobileMailFields,       // Адресаты и текст формы.
    pub attachment_urns: Vec<String>, // Подтверждённые ссылки на файлы.
    pub reply_to_id: Option<String>,  // UUID исходного письма для ответа.
    pub revision: Option<String>,     // Отпечаток полной серверной редакции, None у новой формы.
}
impl MobileMailComposeFields {
    /// Переводит полную форму без потери вложений и связи ответа.
    pub(crate) fn full_fields(&self) -> Result<DraftFields, MobileMailError> {
        Ok(DraftFields {
            attachment_urns: self.attachment_urns.clone(),
            reply_to_id: self.reply_to_id.as_deref().map(id).transpose()?,
            ..self.text.fields()
        })
    }
}
/// Подтверждённый черновик со всеми редактируемыми полями.
#[derive(uniffi::Record)]
pub struct MobileMailComposeDraft {
    pub id: String,                      // UUID черновика.
    pub mailbox: String,                 // UUID отправителя.
    pub fields: MobileMailComposeFields, // Полная редакция.
}
impl From<MailDraft> for MobileMailComposeDraft {
    /// Переносит поля черновика без потери вложений и ответа.
    fn from(d: MailDraft) -> Self {
        let revision = draft_revision(&d);
        Self {
            id: d.id.to_string(),
            mailbox: d.mailbox_id.map(|x| x.to_string()).unwrap_or_default(),
            fields: MobileMailComposeFields {
                text: MobileMailFields {
                    to: d.fields.to_addresses,
                    cc: d.fields.cc_addresses,
                    bcc: d.fields.bcc_addresses,
                    subject: d.fields.subject,
                    body: d.fields.body.editable_text().into_owned(),
                },
                attachment_urns: d.fields.attachment_urns,
                reply_to_id: d.fields.reply_to_id.map(|x| x.to_string()),
                revision: Some(revision),
            },
        }
    }
}
/// Вид ответа на исходное письмо.
#[derive(uniffi::Enum)]
pub enum MobileMailReplyMode {
    Reply,    // Ответ отправителю.
    ReplyAll, // Ответ всем видимым адресатам.
    Forward,  // Пересылка.
}
/// Проверяет принадлежность черновика ящику перед выдачей или записью.
pub(crate) async fn load_full(
    client: &MailClient,
    session: &MailSession,
    mailbox: Uuid,
    draft: Uuid,
) -> Result<MailDraft, MobileMailError> {
    let current = client
        .get_draft(&session.owner, session.generation, draft)
        .await?;
    if current.mailbox_id != Some(mailbox) {
        return Err(MobileMailError::Denied);
    }
    Ok(current)
}
/// Сохраняет полную редакцию с проверкой предыдущих полей.
pub(crate) async fn save_full(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    draft: Uuid,
    fields: MobileMailComposeFields,
    expected: Option<MobileMailComposeFields>,
) -> Result<MobileMailComposeDraft, MobileMailError> {
    let boxes = client
        .list_mailboxes(&session.owner, session.generation)
        .await?;
    if !boxes.iter().any(|m| m.id == mailbox && m.can_send()) {
        return Err(MobileMailError::Denied);
    }
    let mut fields = fields.full_fields()?;
    let result = if let Some(expected) = expected {
        let current = load_full(&client, &session, mailbox, draft).await?;
        verify_revision(&expected, &current)?;
        let expected = current.fields.clone();
        fields = restore_body(fields, &current.fields);
        client
            .update_draft(
                &session.owner,
                session.generation,
                draft,
                &expected,
                &fields,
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
                draft,
                folder.id,
                &fields,
            )
            .await?
    };
    Ok(result.into())
}
/// Готовит форму ответа средствами общего ядра.
pub(crate) async fn reply(
    client: MailClient,
    message: std::sync::Arc<crate::MobileMailMessageRef>,
    mailbox: Uuid,
    mode: MobileMailReplyMode,
) -> Result<MobileMailComposeFields, MobileMailError> {
    let scope = &message.scope;
    let source = client
        .get_message(&scope.session.owner, scope.session.generation, message.id)
        .await?;
    if !scope.contains(&source.summary) {
        return Err(MobileMailError::NotFound);
    }
    let boxes = client
        .list_mailboxes(&scope.session.owner, scope.session.generation)
        .await?;
    let sender = boxes
        .iter()
        .find(|m| m.id == mailbox && m.can_send())
        .ok_or(MobileMailError::Denied)?;
    let mode = match mode {
        MobileMailReplyMode::Reply => workspace_core::mail::ReplyMode::Reply,
        MobileMailReplyMode::ReplyAll => workspace_core::mail::ReplyMode::ReplyAll,
        MobileMailReplyMode::Forward => workspace_core::mail::ReplyMode::Forward,
    };
    let f = workspace_core::mail::reply_fields(&source, sender.address.as_deref(), mode);
    Ok(MobileMailComposeFields {
        text: MobileMailFields {
            to: f.to_addresses,
            cc: f.cc_addresses,
            bcc: f.bcc_addresses,
            subject: f.subject,
            body: f.body.text,
        },
        attachment_urns: f.attachment_urns,
        reply_to_id: f.reply_to_id.map(|x| x.to_string()),
        revision: None,
    })
}

/// Страница полных черновиков выбранного ящика.
#[derive(uniffi::Record)]
pub struct MobileComposeDraftPage {
    pub rows: Vec<MobileMailComposeDraft>, // Редактируемые черновики.
    pub next: Option<std::sync::Arc<MobileDraftCursor>>, // Продолжение выборки.
}
/// Читает черновики с вложениями и связями ответа.
pub(crate) async fn full_drafts(
    client: MailClient,
    session: MailSession,
    mailbox: Uuid,
    cursor: Option<std::sync::Arc<MobileDraftCursor>>,
) -> Result<MobileComposeDraftPage, MobileMailError> {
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
        .filter(|d| d.mailbox_id == Some(mailbox))
        .map(Into::into)
        .collect();
    let next = page.next.map(|marker| {
        std::sync::Arc::new(MobileDraftCursor {
            session,
            mailbox,
            marker,
        })
    });
    Ok(MobileComposeDraftPage { rows, next })
}

/// Сохраняет исходную HTML-часть, если отображаемый текст остался прежним.
pub(crate) fn restore_body(mut fields: DraftFields, current: &DraftFields) -> DraftFields {
    if fields.body.text == current.body.editable_text() {
        fields.body = current.body.clone();
    }
    fields
}

#[cfg(test)]
mod compose_tests {
    //! Проверяет сохранение исходного форматирования при редактировании формы.

    use super::*;

    /// Оставляет HTML при изменении темы и удаляет его при изменении текста.
    #[test]
    fn preserves_html_only_for_unchanged_text() {
        let current = DraftFields {
            body: DraftBody {
                text: "Hello".into(),
                html: Some("<p><b>Hello</b></p>".into()),
            },
            ..Default::default()
        };
        let mut edited = DraftFields {
            subject: "New subject".into(),
            body: DraftBody {
                text: "Hello".into(),
                html: None,
            },
            ..Default::default()
        };
        let preserved = restore_body(edited.clone(), &current);
        assert_eq!(preserved.body, current.body);
        assert_eq!(preserved.subject, "New subject");
        edited.body.text = "Changed".into();
        assert_eq!(restore_body(edited.clone(), &current), edited);
    }

    /// Проверяет передачу вложений и ссылки ответа в Core.
    #[test]
    fn forwards_attachment_and_reply_fields() {
        let fields = MobileMailComposeFields {
            text: MobileMailFields {
                to: vec!["a@example.org".into()],
                cc: vec![],
                bcc: vec![],
                subject: "Hi".into(),
                body: "Text".into(),
            },
            attachment_urns: vec!["urn:example".into()],
            reply_to_id: Some("00000000-0000-0000-0000-000000000001".into()),
            revision: None,
        };
        let result = fields.full_fields().unwrap();
        assert_eq!(result.attachment_urns, fields.attachment_urns);
        assert_eq!(
            result.reply_to_id.unwrap().to_string(),
            fields.reply_to_id.unwrap()
        );
    }
}

/// Отпечаток включает HTML и остальные поля, которые Swift не редактирует напрямую.
fn draft_revision(draft: &MailDraft) -> String {
    use sha2::{Digest, Sha256};
    let fields = &draft.fields;
    let snapshot = serde_json::json!([
        draft.id.to_string(),
        draft.mailbox_id.map(|x| x.to_string()),
        draft.folder_id.to_string(),
        draft.updated_at,
        fields.to_addresses,
        fields.cc_addresses,
        fields.bcc_addresses,
        fields.subject,
        fields.body.text,
        fields.body.html,
        fields.attachment_urns,
        fields.reply_to_id.map(|x| x.to_string())
    ]);
    format!("{:x}", Sha256::digest(snapshot.to_string().as_bytes()))
}

/// Проверяет, что клиент редактировал именно эту полную редакцию.
pub(crate) fn verify_revision(
    fields: &MobileMailComposeFields,
    draft: &MailDraft,
) -> Result<(), MobileMailError> {
    if fields.revision.as_deref() != Some(draft_revision(draft).as_str()) {
        return Err(MobileMailError::Conflict);
    }
    Ok(())
}

#[cfg(test)]
mod revision_tests {
    //! Проверяет конфликт при изменении скрытой HTML-части черновика.
    use super::*;

    /// Даже при одинаковом видимом тексте разные ссылки дают разные редакции.
    #[test]
    fn detects_html_only_change() {
        let mut draft = MailDraft {
            id: Uuid::new_v4(),
            folder_id: Uuid::new_v4(),
            mailbox_id: Some(Uuid::new_v4()),
            from_address: "sender@example.org".into(),
            fields: DraftFields {
                body: DraftBody {
                    text: "Hello".into(),
                    html: Some("<a href=\"https://a.example\">Hello</a>".into()),
                },
                ..Default::default()
            },
            updated_at: "same".into(),
        };
        let snapshot = MobileMailComposeDraft::from(draft.clone());
        assert!(verify_revision(&snapshot.fields, &draft).is_ok());
        draft.fields.body.html = Some("<a href=\"https://b.example\">Hello</a>".into());
        assert_eq!(
            verify_revision(&snapshot.fields, &draft),
            Err(MobileMailError::Conflict)
        );
    }
}
