//! Подготавливает папки черновиков и отправленных для выбранного ящика.
//! Сверяет результат записи, если папку мог одновременно создать сервер или другой клиент.

use std::collections::HashSet;

use reqwest::{Method, StatusCode};
use serde::Serialize;
use uuid::Uuid;

use crate::context::{OwnerContext, SessionGeneration};

use super::{FOLDERS_PATH, Folder, FolderKind, MailClient, MailError, wire::FolderRow};

/// Параметры создания служебной папки в уже подключённом ящике.
#[derive(Serialize)]
struct SystemFolderPost<'a> {
    external_account_uuid: Uuid, // Ящик черновиков или отправленных писем.
    kind: &'static str,          // Серверное назначение папки.
    name: &'a str,               // Свободное имя папки внутри этого ящика.
}

impl MailClient {
    /// Возвращает существующую служебную папку ящика или подготавливает её через API.
    pub async fn ensure_system_folder(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        mailbox_id: Uuid,
        kind: FolderKind,
    ) -> Result<Folder, MailError> {
        let (wire_kind, base_name) = match kind {
            FolderKind::Drafts => ("drafts", "Drafts"),
            FolderKind::Sent => ("sent", "Sent"),
            _ => return Err(MailError::Validation),
        };
        if mailbox_id.is_nil() {
            return Err(MailError::Validation);
        }

        let mut folders = self.list_folders(owner, generation).await?;
        if let Some(folder) = find_system_folder(&folders, mailbox_id, kind) {
            return Ok(folder.clone());
        }

        let mut retried = false;
        loop {
            let name = available_name(&folders, mailbox_id, base_name);
            let request = SystemFolderPost {
                external_account_uuid: mailbox_id,
                kind: wire_kind,
                name: &name,
            };
            let uncertainty = match self
                .write_response::<FolderRow, _>(
                    owner,
                    generation,
                    Method::POST,
                    FOLDERS_PATH,
                    StatusCode::CREATED,
                    Some(&request),
                )
                .await
            {
                Ok(row) => {
                    if let Some(row) = row
                        && let Ok(folder) = row.into_folder(owner)
                        && folder.mailbox_id == Some(mailbox_id)
                        && folder.kind == kind
                        && folder.name == name
                    {
                        self.auth.with_active_generation(owner, generation, || ())?;
                        return Ok(folder);
                    }
                    MailError::UnknownWrite
                }
                Err(
                    error @ (MailError::Conflict | MailError::Validation | MailError::UnknownWrite),
                ) => error,
                Err(error) => return Err(error),
            };

            // Сервер разрешает только одну живую папку каждого служебного вида в ящике.
            // Другой клиент или импорт IMAP могли закончить создание раньше нас.
            folders = match self.list_folders(owner, generation).await {
                Ok(folders) => folders,
                Err(error @ MailError::Auth(_)) => return Err(error),
                Err(_) => return Err(MailError::UnknownWrite),
            };
            if let Some(folder) = find_system_folder(&folders, mailbox_id, kind) {
                return Ok(folder.clone());
            }
            // Повторяем сразу только при видимой коллизии имени и выбираем новое имя.
            if retried
                || !folders
                    .iter()
                    .any(|folder| folder.mailbox_id == Some(mailbox_id) && folder.name == name)
            {
                return Err(uncertainty);
            }
            retried = true;
        }
    }
}

/// Ищет папку по назначению в конкретном ящике независимо от её имени.
fn find_system_folder(folders: &[Folder], mailbox_id: Uuid, kind: FolderKind) -> Option<&Folder> {
    folders
        .iter()
        .find(|folder| folder.mailbox_id == Some(mailbox_id) && folder.kind == kind)
}

/// Подбирает свободное имя, чтобы пользовательские папки остались на месте.
fn available_name(folders: &[Folder], mailbox_id: Uuid, base: &str) -> String {
    let names: HashSet<_> = folders
        .iter()
        .filter(|folder| folder.mailbox_id == Some(mailbox_id))
        .map(|folder| folder.name.as_str())
        .collect();
    // Провайдер может позже импортировать обычную папку Drafts или Sent с таким именем.
    let mut name = format!("{base} (Workspace)");
    let mut suffix = 2;
    while names.contains(name.as_str()) {
        name = format!("{base} (Workspace {suffix})");
        suffix += 1;
    }
    name
}
