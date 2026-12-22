//! Разбирает ответы Workspace Mail API и проверяет их связь с запросившим аккаунтом.
//! Описывает формат ящиков, папок, списка и карточки письма.

use serde::Deserialize;
use uuid::Uuid;

use crate::context::OwnerContext;

use super::{
    DeliveryStatus, Folder, FolderKind, MailError, Mailbox, MailboxStatus, MessageDetails,
    MessageSummary,
    body::{html_as_text, html_preview, preview},
};

/// Поля внешнего подключения, нужные для выбора ящика.
#[derive(Deserialize)]
pub(super) struct MailboxRow {
    #[serde(flatten)]
    identity: MailboxIdentityRow, // Общие поля внешнего подключения.
    settings: Option<MailboxSettings>, // Только почтовый адрес из настроек.
}

/// Общие поля списка и карточки подключения. Настройки провайдера читаются отдельно.
#[derive(Deserialize)]
pub(super) struct MailboxIdentityRow {
    uuid: Uuid,                        // Идентификатор подключения на сервере.
    project_id: String,                // Проект, который владеет подключением.
    owner_user_uuid: Option<String>,   // Пользователь, если сервер его указал.
    provider: String,                  // Тип поставщика внешнего сервиса.
    status: String,                    // Состояние подключения по данным сервера.
    disabled: bool,                    // Остановлена ли синхронизация.
    error_description: Option<String>, // Детали ошибки, когда они есть.
    capabilities: Vec<String>,         // Разделы Workspace, которым доступно подключение.
}

/// Оставляет только почтовый адрес из настроек подключения.
#[derive(Deserialize)]
struct MailboxSettings {
    email: Option<String>, // Может отсутствовать у поставщика, который не ведёт почту.
}

impl MailboxRow {
    /// Возвращает ящик этого проекта, если подключение обслуживает почту.
    pub(super) fn into_mailbox(self, owner: &OwnerContext) -> Result<Option<Mailbox>, MailError> {
        self.identity
            .into_mailbox(owner, self.settings.and_then(|settings| settings.email))
    }
}

impl MailboxIdentityRow {
    /// Сверяет UUID карточки с запрошенным подключением.
    pub(super) fn check_id(&self, id: Uuid) -> Result<(), MailError> {
        if self.uuid != id {
            return Err(MailError::InvalidResponse);
        }
        Ok(())
    }

    /// Возвращает поля почтового ящика после проверки проекта и пользователя.
    pub(super) fn into_mailbox(
        self,
        owner: &OwnerContext,
        address: Option<String>,
    ) -> Result<Option<Mailbox>, MailError> {
        check_project(owner, &self.project_id, self.uuid)?;
        if self
            .owner_user_uuid
            .as_ref()
            .is_some_and(|user| user != &owner.user_id)
        {
            return Err(MailError::InvalidResponse);
        }
        if !self
            .capabilities
            .iter()
            .any(|capability| capability == "mail")
        {
            return Ok(None);
        }
        let status = match self.status.as_str() {
            "new" => MailboxStatus::New,
            "syncing" => MailboxStatus::Syncing,
            "active" => MailboxStatus::Active,
            "error" => MailboxStatus::Error,
            _ => MailboxStatus::Unknown,
        };
        Ok(Some(Mailbox {
            id: self.uuid,
            provider: self.provider,
            address,
            status,
            disabled: self.disabled,
            error_description: self.error_description,
        }))
    }
}

/// Поля ответа с папкой и её счётчиком.
#[derive(Deserialize)]
pub(super) struct FolderRow {
    uuid: Uuid,                          // Идентификатор папки на сервере.
    project_id: String,                  // Проект, который владеет папкой.
    external_account_uuid: Option<Uuid>, // Пусто для папки самого Workspace.
    name: String,                        // Имя папки.
    kind: String,                        // Назначение папки.
    unread_count: u64,                   // Серверный счётчик непрочитанных писем.
}

impl FolderRow {
    /// Подтверждает проект и переводит серверный вид папки в модель почты.
    pub(super) fn into_folder(self, owner: &OwnerContext) -> Result<Folder, MailError> {
        check_project(owner, &self.project_id, self.uuid)?;
        let kind = match self.kind.as_str() {
            "archive" => FolderKind::Archive,
            "custom" => FolderKind::Custom,
            "drafts" => FolderKind::Drafts,
            "inbox" => FolderKind::Inbox,
            "sent" => FolderKind::Sent,
            "spam" => FolderKind::Spam,
            "trash" => FolderKind::Trash,
            _ => FolderKind::Unknown,
        };
        Ok(Folder {
            id: self.uuid,
            mailbox_id: self.external_account_uuid,
            name: self.name,
            kind,
            unread_count: self.unread_count,
        })
    }
}

/// Общие поля писем в списке и карточке.
#[derive(Deserialize)]
pub(super) struct MessageRow {
    uuid: Uuid,                          // Идентификатор письма на сервере.
    project_id: String,                  // Проект, который владеет письмом.
    folder_uuid: Uuid,                   // Идентификатор текущей папки.
    external_account_uuid: Option<Uuid>, // Внешний ящик, когда письмо к нему привязано.
    created_at: String,                  // Время создания записи.
    sent_at: Option<String>,             // Время отправки, если сервер его знает.
    from_address: String,                // Адрес отправителя.
    to_addresses: Vec<String>,           // Основные получатели.
    subject: String,                     // Тема письма.
    read: bool,                          // Письмо отмечено прочитанным.
    starred: bool,                       // Письмо отмечено звёздочкой.
    draft: bool,                         // Редактируемые черновики приходят через другую коллекцию.
    delivery_status: String,             // Состояние доставки по данным сервера.
    attachment_urns: Vec<String>,        // Ссылки на файлы в Workspace.
    payload: Option<BodyPayload>,        // Части тела письма для превью или чтения.
}

impl MessageRow {
    /// Проверяет строку списка и извлекает только короткое превью тела.
    pub(super) fn into_summary(
        mut self,
        owner: &OwnerContext,
    ) -> Result<MessageSummary, MailError> {
        self.check(owner)?;
        let preview = self
            .payload
            .take()
            .map(BodyPayload::into_preview)
            .unwrap_or_default();
        Ok(self.summary_with_preview(preview))
    }

    /// Подтверждает проект и проверяет, что ответ содержит письмо.
    fn check(&self, owner: &OwnerContext) -> Result<(), MailError> {
        check_project(owner, &self.project_id, self.uuid)?;
        if self.draft || self.folder_uuid.is_nil() {
            return Err(MailError::InvalidResponse);
        }
        Ok(())
    }

    /// Переносит проверенные поля в модель почты с уже подготовленным превью.
    fn summary_with_preview(self, preview: String) -> MessageSummary {
        let delivery_status = match self.delivery_status.as_str() {
            "draft" => DeliveryStatus::Draft,
            "queued" => DeliveryStatus::Queued,
            "sent" => DeliveryStatus::Sent,
            "failed" => DeliveryStatus::Failed,
            "received" => DeliveryStatus::Received,
            _ => DeliveryStatus::Unknown,
        };
        MessageSummary {
            id: self.uuid,
            folder_id: self.folder_uuid,
            mailbox_id: self.external_account_uuid,
            from_address: self.from_address,
            to_addresses: self.to_addresses,
            subject: self.subject,
            created_at: self.created_at,
            sent_at: self.sent_at,
            read: self.read,
            starred: self.starred,
            delivery_status,
            attachment_urns: self.attachment_urns,
            preview,
        }
    }
}

/// Дополняет сведения списка полями, которые нужны при открытии письма.
#[derive(Deserialize)]
pub(super) struct MessageDetailsRow {
    #[serde(flatten)]
    summary: MessageRow, // Общие поля письма лежат в том же объекте JSON.
    cc_addresses: Vec<String>,   // Получатели открытой копии.
    bcc_addresses: Vec<String>,  // Получатели скрытой копии.
    reply_to_uuid: Option<Uuid>, // Идентификатор письма, на которое ответили.
}

impl MessageDetailsRow {
    /// Проверяет UUID письма и готовит текст для чтения.
    pub(super) fn into_details(
        mut self,
        owner: &OwnerContext,
        id: Uuid,
    ) -> Result<MessageDetails, MailError> {
        if self.summary.uuid != id {
            return Err(MailError::InvalidResponse);
        }
        self.summary.check(owner)?;
        let has_html = self.summary.payload.as_ref().is_some_and(|payload| {
            let BodyPayload::Multipart { parts, .. } = payload;
            parts
                .iter()
                .any(|part| matches!(part, BodyPart::Html { .. }))
        });
        let document = self.summary.payload.as_ref().and_then(|payload| {
            let BodyPayload::Multipart {
                parts,
                inline_images,
            } = payload;
            parts.iter().find_map(|part| match part {
                BodyPart::Html { content } => super::body::safe_mail_document(
                    content,
                    inline_images,
                    &self.summary.attachment_urns,
                ),
                _ => None,
            })
        });
        let (safe_html, image_refs) =
            document.map_or((None, Vec::new()), |(html, images)| (Some(html), images));
        let body = self
            .summary
            .payload
            .take()
            .map(BodyPayload::into_text)
            .unwrap_or_default();
        let summary = self.summary.summary_with_preview(preview(&body));
        Ok(MessageDetails {
            summary,
            cc_addresses: self.cc_addresses,
            bcc_addresses: self.bcc_addresses,
            reply_to_id: self.reply_to_uuid,
            body,
            has_html,
            safe_html,
            image_refs,
        })
    }
}

/// Тело письма, которое API всегда передаёт как массив частей.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum BodyPayload {
    Multipart {
        parts: Vec<BodyPart>, // Текст и HTML письма.
        #[serde(default)]
        inline_images: serde_json::Value, // Необязательная карта CID.
    },
}

/// Один из доступных вариантов письма. Неизвестный вид можно пропустить.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum BodyPart {
    Text {
        content: String,
    }, // Обычный текст письма.
    Html {
        content: String,
    }, // HTML, который преобразуется в текст внутри Core.
    #[serde(other)]
    Unknown, // Вид части, который эта версия клиента не использует.
}

impl BodyPayload {
    /// Собирает части черновика отдельно, чтобы повторно сохранить текст и HTML.
    pub(super) fn into_parts(self) -> (String, Option<String>) {
        let Self::Multipart { parts, .. } = self;
        let mut text = Vec::new();
        let mut html = Vec::new();
        for part in parts {
            match part {
                BodyPart::Text { content } => text.push(content),
                BodyPart::Html { content } => html.push(content),
                BodyPart::Unknown => {}
            }
        }
        (text.join("\n"), (!html.is_empty()).then(|| html.join("\n")))
    }

    /// Находит непустую текстовую часть или первый пригодный HTML-вариант.
    fn preferred_part(self) -> Option<BodyPart> {
        let Self::Multipart { parts, .. } = self;
        let mut html = None;
        for part in parts {
            match part {
                BodyPart::Text { ref content } if !content.trim().is_empty() => return Some(part),
                BodyPart::Html { ref content } if html.is_none() && !content.trim().is_empty() => {
                    html = Some(part);
                }
                _ => {}
            }
        }
        html
    }

    /// Готовит короткую строку списка. Из HTML разбирает только начало.
    fn into_preview(self) -> String {
        match self.preferred_part() {
            Some(BodyPart::Text { content }) => preview(&content),
            Some(BodyPart::Html { content }) => html_preview(&content),
            _ => String::new(),
        }
    }

    /// Возвращает полное тело для карточки в виде обычного текста.
    fn into_text(self) -> String {
        match self.preferred_part() {
            Some(BodyPart::Text { content }) => content,
            Some(BodyPart::Html { content }) => html_as_text(&content),
            _ => String::new(),
        }
    }
}

/// Проверяет публичные поля владения и идентификатор в ответе.
pub(super) fn check_project(
    owner: &OwnerContext,
    project_id: &str,
    id: Uuid,
) -> Result<(), MailError> {
    // UUID пользователя сервер скрывает в ответе. Доступ к нему проверяет по токену.
    if owner.project_id != project_id || id.is_nil() {
        return Err(MailError::InvalidResponse);
    }
    Ok(())
}
