//! Описывает редактируемый черновик, его поля и преобразование в API Workspace.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::context::OwnerContext;

use super::super::{
    MailError,
    body::html_as_text,
    wire::{BodyPayload, check_project},
};

/// Редактируемые части письма и ссылки, сохраняемые на сервере.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DraftFields {
    pub to_addresses: Vec<String>,    // Основные адресаты.
    pub cc_addresses: Vec<String>,    // Открытая копия.
    pub bcc_addresses: Vec<String>,   // Скрытая копия.
    pub subject: String,              // Тема письма, которую можно оставить пустой.
    pub body: DraftBody,              // Содержимое письма в обычном тексте и HTML.
    pub attachment_urns: Vec<String>, // Подтверждённые ссылки на файлы Workspace.
    pub reply_to_id: Option<Uuid>,    // Исходное письмо в том же ящике, если это ответ.
}

/// Обычный текст и необязательная альтернатива для форматированного письма.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DraftBody {
    pub text: String,         // Обычная текстовая часть.
    pub html: Option<String>, // HTML, который сохраняется отдельно от текста.
}

impl DraftBody {
    /// Создаёт HTML из Markdown с выключенными сырым HTML и опасными схемами ссылок.
    pub fn from_markdown(source: &str) -> Self {
        if source.trim().is_empty() {
            return Self::default();
        }
        let html = markdown::to_html_with_options(source, &markdown::Options::gfm())
            .unwrap_or_else(|_| markdown::to_html(source));
        if html.is_empty() {
            return Self {
                text: source.to_owned(),
                html: None,
            };
        }
        let text = html_as_text(&html);
        Self {
            text,
            html: Some(html),
        }
    }

    /// Показывает обычный текст или его представление из сохранившейся HTML-части.
    pub fn editable_text(&self) -> Cow<'_, str> {
        if self.text.trim().is_empty()
            && let Some(html) = &self.html
        {
            Cow::Owned(html_as_text(html))
        } else {
            Cow::Borrowed(&self.text)
        }
    }
}

/// Сохранённый серверный черновик и его неизменяемый адрес в почте.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MailDraft {
    pub id: Uuid,                 // UUID, который сохранится при отправке.
    pub folder_id: Uuid,          // Папка, выбранная при создании.
    pub mailbox_id: Option<Uuid>, // Внешний отправитель или локальный ящик без SMTP.
    pub from_address: String,     // Подтверждённый сервером адрес отправителя.
    pub fields: DraftFields,      // Сохранённые редактируемые поля.
    pub updated_at: String,       // Серверное время последнего сохранения.
}

/// Ответ коллекции или карточки черновика до проверки владельца.
#[derive(Deserialize)]
pub(super) struct DraftRow {
    uuid: Uuid,                          // UUID в базе сервера.
    project_id: String,                  // Определяет проект организации.
    folder_uuid: Uuid,                   // Папка текущего черновика.
    external_account_uuid: Option<Uuid>, // Отправитель, если черновик привязан к внешнему ящику.
    from_address: String,                // Установленный сервером адрес.
    updated_at: String,                  // Время последней записи в формате API.
    draft: bool,                         // True только для редактируемых записей.
    delivery_status: String,             // Проверяется перед выдачей записи как черновика.
    to_addresses: Vec<String>,           // Основные адресаты письма.
    cc_addresses: Vec<String>,           // Открытая копия.
    bcc_addresses: Vec<String>,          // Скрытая копия.
    reply_to_uuid: Option<Uuid>,         // Исходное письмо при ответе.
    subject: String,                     // Тема письма.
    payload: BodyPayload,                // Текстовые части и HTML.
    attachment_urns: Vec<String>,        // Ссылки на файлы Workspace.
}

impl DraftRow {
    /// Проверяет проект и тип ресурса, сохраняя исходные части для редактирования.
    pub(super) fn into_draft(self, owner: &OwnerContext) -> Result<MailDraft, MailError> {
        check_project(owner, &self.project_id, self.uuid)?;
        if self.folder_uuid.is_nil()
            || !self.draft
            || !matches!(self.delivery_status.as_str(), "draft" | "failed")
        {
            return Err(MailError::InvalidResponse);
        }
        let (text, html) = self.payload.into_parts();
        Ok(MailDraft {
            id: self.uuid,
            folder_id: self.folder_uuid,
            mailbox_id: self.external_account_uuid,
            from_address: self.from_address,
            updated_at: self.updated_at,
            fields: DraftFields {
                to_addresses: self.to_addresses,
                cc_addresses: self.cc_addresses,
                bcc_addresses: self.bcc_addresses,
                reply_to_id: self.reply_to_uuid,
                subject: self.subject,
                body: DraftBody { text, html },
                attachment_urns: self.attachment_urns,
            },
        })
    }
}

/// Данные, с которыми сверяется ответ сохранения.
pub(super) struct ExpectedDraft<'a> {
    pub id: Uuid,                 // Тот же черновик.
    pub folder_id: Uuid,          // Та же физическая папка.
    pub mailbox_id: Option<Uuid>, // Тот же внешний ящик или Workspace.
    pub fields: &'a DraftFields,  // Снимок полей исходной команды.
}

impl ExpectedDraft<'_> {
    /// Проверяет совпадение адреса черновика и всей редакции перед подтверждением.
    pub(super) fn matches(&self, draft: &MailDraft) -> bool {
        draft.id == self.id
            && draft.folder_id == self.folder_id
            && draft.mailbox_id == self.mailbox_id
            && &draft.fields == self.fields
    }
}

/// Создаёт черновик с клиентским UUID в указанной папке.
#[derive(Serialize)]
pub(super) struct CreateDraftWire<'a> {
    pub uuid: Uuid,        // Используется во всех повторных запросах.
    pub folder_uuid: Uuid, // Определяет отправителя и расположение.
    #[serde(flatten)]
    pub fields: DraftFieldsWire<'a>, // Вместе с адресом передаётся полная редакция.
}

/// Описывает только поля, которые сервер разрешает менять в черновике.
#[derive(Serialize)]
pub(super) struct DraftFieldsWire<'a> {
    to_addresses: &'a [String],    // Основные адресаты.
    cc_addresses: &'a [String],    // Открытая копия.
    bcc_addresses: &'a [String],   // Скрытая копия.
    subject: &'a str,              // Тема письма.
    payload: DraftBodyWire<'a>,    // Текстовые варианты тела.
    attachment_urns: &'a [String], // Ссылки на загруженные файлы.
    reply_to_uuid: Option<Uuid>,   // None также очищает прежнее исходное письмо.
}

/// Передаёт отдельные части тела по контракту API.
#[derive(Serialize)]
struct DraftBodyWire<'a> {
    kind: &'static str,        // Серверный тип multipart.
    parts: Vec<DraftPart<'a>>, // Обычный текст и HTML, если сохранены.
}

/// Передаёт один текстовый вариант черновика.
#[derive(Serialize)]
struct DraftPart<'a> {
    kind: &'static str, // text или html.
    content: &'a str,   // Полное содержимое этой части.
}

impl DraftFields {
    /// Убирает крайние пробелы адресов и отклоняет поля, которые нельзя сохранить.
    pub(super) fn normalized(&self, id: Uuid) -> Result<Self, MailError> {
        if self.subject.chars().count() > 2048
            || has_line_break(&self.subject)
            || self
                .reply_to_id
                .is_some_and(|reply| reply.is_nil() || reply == id)
            || self
                .attachment_urns
                .iter()
                .any(|urn| urn.is_empty() || urn.chars().count() > 4096 || has_line_break(urn))
        {
            return Err(MailError::Validation);
        }
        let mut fields = self.clone();
        for addresses in [
            &mut fields.to_addresses,
            &mut fields.cc_addresses,
            &mut fields.bcc_addresses,
        ] {
            for address in addresses {
                if has_line_break(address) {
                    return Err(MailError::Validation);
                }
                let trimmed = address.trim();
                if trimmed.is_empty() || trimmed.chars().count() > 2048 {
                    return Err(MailError::Validation);
                }
                *address = trimmed.to_owned();
            }
        }
        fields.body.html = fields.body.html.filter(|html| !html.is_empty());
        Ok(fields)
    }

    /// Проверяет, что в сохранённом снимке есть хотя бы один адресат и тело.
    pub(super) fn sendable(&self) -> bool {
        Self::has_sendable_content(
            self.to_addresses
                .iter()
                .chain(&self.cc_addresses)
                .chain(&self.bcc_addresses)
                .map(String::as_str),
            &self.body.text,
            self.body.html.as_deref(),
        )
    }

    /// Проверяет наличие адресата и тела до сохранения, чтобы редактор мог показать доступность отправки.
    /// Проверки редакции и прав остаются частью команды отправки.
    pub fn has_sendable_content<'a>(
        mut addresses: impl Iterator<Item = &'a str>,
        text: &str,
        html: Option<&str>,
    ) -> bool {
        addresses.any(|address| !address.trim().is_empty())
            && (!text.trim().is_empty() || html.is_some_and(|html| !html.trim().is_empty()))
    }

    /// Собирает набор редактируемых полей без изменения UUID или отправителя.
    pub(super) fn as_wire(&self) -> DraftFieldsWire<'_> {
        let mut parts = Vec::new();
        if !self.body.text.is_empty() {
            parts.push(DraftPart {
                kind: "text",
                content: &self.body.text,
            });
        }
        if let Some(html) = &self.body.html {
            parts.push(DraftPart {
                kind: "html",
                content: html,
            });
        }
        DraftFieldsWire {
            to_addresses: &self.to_addresses,
            cc_addresses: &self.cc_addresses,
            bcc_addresses: &self.bcc_addresses,
            subject: &self.subject,
            payload: DraftBodyWire {
                kind: "multipart",
                parts,
            },
            attachment_urns: &self.attachment_urns,
            reply_to_uuid: self.reply_to_id,
        }
    }
}

/// Защищает поля, которые сервер переносит в почтовые заголовки.
fn has_line_break(value: &str) -> bool {
    value.contains(['\r', '\n', '\0'])
}

#[cfg(test)]
mod tests {
    use super::DraftFields;

    /// Отправка требует адресата и содержимого в обычной текстовой или HTML-части.
    #[test]
    fn sendable_content_requires_an_address_and_a_body() {
        assert!(!DraftFields::has_sendable_content(
            ["  "].into_iter(),
            "Письмо",
            None
        ));
        assert!(!DraftFields::has_sendable_content(
            ["team@example.test"].into_iter(),
            " \n ",
            None
        ));
        assert!(DraftFields::has_sendable_content(
            ["team@example.test"].into_iter(),
            "Письмо",
            None
        ));
        assert!(DraftFields::has_sendable_content(
            ["team@example.test"].into_iter(),
            "",
            Some("<p>Письмо</p>")
        ));
    }
}
