//! Выделяет идентификаторы почты из общего журнала Workspace для повторной сверки с сервером.

use serde_json::Value;
use uuid::Uuid;

use crate::context::OwnerContext;

use super::MailError;

/// Почтовый ресурс, снимок которого мог измениться на сервере.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailResource {
    Mailbox, // Внешнее подключение. Его возможности перечитываются из API.
    Folder,  // Физическая почтовая папка.
    Message, // Письмо, включая принятое сервером исходящее.
    Draft,   // Редактируемый черновик.
}

/// Вид изменения ресурса, который сообщил сервер в журнале.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailChangeKind {
    Created, // Ресурс появился в серверном журнале.
    Updated, // Изменилась запись или папка письма.
    Deleted, // Ресурс удалён или черновик уже передан на отправку.
}

/// Сигнал перечитать серверные данные, не раскрывающий содержимое почты.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MailChange {
    pub resource: MailResource,   // Коллекция, в которой произошла запись.
    pub id: Uuid,                 // UUID самого изменившегося ресурса.
    pub kind: MailChangeKind,     // Вид изменения в журнале Workspace.
    pub folder_id: Option<Uuid>,  // Текущая папка из события или сама изменившаяся папка.
    pub mailbox_id: Option<Uuid>, // Связь из снимка, если сервер её прислал. None также допустим при удалении.
}

/// Извлекает почтовое изменение после проверки владельца внешнего конверта события.
pub(crate) fn decode_change(
    owner: &OwnerContext,
    object_type: &str,
    action: &str,
    payload: &Value,
) -> Result<Option<MailChange>, MailError> {
    let (resource, prefix) = match object_type {
        "external_account" => (MailResource::Mailbox, "external_account"),
        "mail_folder" => (MailResource::Folder, "mail.folder"),
        "mail_message" => (MailResource::Message, "mail.message"),
        "mail_draft" => (MailResource::Draft, "mail.draft"),
        _ => return Ok(None),
    };
    let kind = match action {
        "created" => MailChangeKind::Created,
        "updated" => MailChangeKind::Updated,
        "deleted" => MailChangeKind::Deleted,
        _ => return Ok(None),
    };
    let payload_kind = payload["kind"].as_str().unwrap_or_default();
    if payload_kind.rsplit_once('.') != Some((prefix, action)) {
        return Err(MailError::InvalidResponse);
    }
    let id = optional_uuid(payload, "uuid")?.ok_or(MailError::InvalidResponse)?;
    let snapshot = &payload["snapshot"];
    if !snapshot.is_object()
        || optional_uuid(snapshot, "uuid")? != Some(id)
        || snapshot
            .get("project_id")
            .is_some_and(|project| project.as_str() != Some(&owner.project_id))
        || snapshot
            .get("owner_user_uuid")
            .is_some_and(|user| user.as_str() != Some(&owner.user_id))
    {
        return Err(MailError::InvalidResponse);
    }
    let folder_id = if resource == MailResource::Folder {
        Some(id)
    } else {
        optional_uuid(snapshot, "folder_uuid")?
    };
    let mailbox_id = if resource == MailResource::Mailbox {
        Some(id)
    } else {
        optional_uuid(snapshot, "external_account_uuid")?
    };
    Ok(Some(MailChange {
        resource,
        id,
        kind,
        folder_id,
        mailbox_id,
    }))
}

/// Читает идентификатор, позволяя серверу оставить необязательную связь пустой.
fn optional_uuid(object: &Value, field: &str) -> Result<Option<Uuid>, MailError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(|raw| Uuid::parse_str(raw).ok())
            .filter(|id| !id.is_nil())
            .map(Some)
            .ok_or(MailError::InvalidResponse),
    }
}
