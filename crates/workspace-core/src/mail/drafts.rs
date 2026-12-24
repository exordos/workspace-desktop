//! Хранит и отправляет серверные черновики от имени текущего входа.
//! Здесь находятся команды и сверка результата, а в wire — поля API и их проверка.

mod wire;

use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
};

use reqwest::{Method, StatusCode};
use uuid::Uuid;

use self::wire::{CreateDraftWire, DraftRow, ExpectedDraft};
use super::{
    DeliveryStatus, FolderKind, MAILBOXES_PATH, MailClient, MailError, Mailbox, MessageDetails,
    MessageQuery, MessageScope, OwnerContext, SessionGeneration,
    wire::{MailboxRow, MessageDetailsRow},
};

pub use wire::{DraftBody, DraftFields, MailDraft};

const DRAFTS_PATH: &str = "/api/workspace/v1/mail/drafts/";

/// Связывает продолжение списка с конкретной сессией и областью черновиков.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DraftPageMarker {
    id: Uuid,                      // UUID последнего черновика предыдущей страницы.
    owner: OwnerContext,           // Владелец прежней страницы.
    generation: SessionGeneration, // Поколение входа, выдавшего запрос.
    scope: MessageScope,           // Папка или ящик прежней страницы.
}

/// Черновики в порядке сервера с необязательным продолжением списка.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DraftPage {
    pub drafts: Vec<MailDraft>, // Редактируемые черновики выбранной области.
    pub next: Option<DraftPageMarker>, // None, когда продолжения больше нет.
}

/// Доступный для чтения ящик, где сервер показал физическую папку черновиков.
pub struct DraftMailbox {
    pub mailbox_id: Uuid,        // Внешний ящик, по которому можно читать черновики.
    pub drafts_folder_id: Uuid,  // Первая подтверждённая папка черновиков этого ящика.
    pub title: String,           // Название папки, пригодное как запасная подпись.
    pub address: Option<String>, // Подпись из настроек, если доступна.
    pub can_send: bool,          // Ящик сейчас готов к отправке. Команда проверит это повторно.
}

/// Устойчивый адрес черновика, отправку которого ещё нужно сверить.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingMailSend {
    pub mailbox_id: Uuid, // Ящик, которым была начата отправка.
    pub draft_id: Uuid,   // UUID общего черновика и будущего исходящего письма.
}

/// Резерв конкретной попытки. Поздний результат может снять только эту запись.
#[derive(Clone, Copy)]
pub(super) struct MailSendGuard<'a> {
    storage: &'a crate::storage::Storage, // База исходного профиля.
    mailbox: Uuid,                        // Ящик черновика.
    draft: Uuid,                          // UUID общего черновика и будущего исходящего письма.
    attempt: &'a str, // UUID запроса или пустая строка из прежней версии SQLite.
}

impl MailSendGuard<'_> {
    /// Записывает намерение отправить письмо, если в базе ещё нет другого резерва.
    pub(super) fn reserve(self, owner: &OwnerContext) -> Result<(), MailError> {
        if self
            .storage
            .reserve_mail_send_attempt(owner, self.mailbox, self.draft, self.attempt)
            .map_err(|_| MailError::UnknownWrite)?
        {
            Ok(())
        } else {
            Err(MailError::UnknownWrite)
        }
    }

    /// Снимает точную попытку, даже если позже у письма появился новый резерв.
    pub(super) fn finish(self, owner: &OwnerContext) -> Result<(), MailError> {
        self.storage
            .finish_mail_send_attempt(owner, self.mailbox, self.draft, self.attempt)
            .map_err(|_| MailError::UnknownWrite)
    }
}

impl MailClient {
    /// Находит ящики по доступным папкам черновиков, даже если настройки ящика недоступны.
    pub async fn list_draft_mailboxes(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<DraftMailbox>, MailError> {
        let folders = self.list_folders(owner, generation).await?;
        let mut seen = HashSet::new();
        let folders: Vec<_> = folders
            .into_iter()
            .filter_map(|folder| {
                let id = folder.mailbox_id?;
                (folder.kind == FolderKind::Drafts && seen.insert(id)).then_some((id, folder))
            })
            .collect();
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        let mailboxes: HashMap<_, _> = match self.list_mailboxes(owner, generation).await {
            Ok(mailboxes) => mailboxes
                .into_iter()
                .map(|mailbox| (mailbox.id, mailbox))
                .collect(),
            Err(error @ MailError::Auth(_)) => return Err(error),
            Err(_) => HashMap::new(),
        };
        Ok(folders
            .into_iter()
            .map(|(mailbox_id, folder)| {
                let mailbox = mailboxes.get(&mailbox_id);
                DraftMailbox {
                    mailbox_id,
                    drafts_folder_id: folder.id,
                    title: folder.name,
                    address: mailbox.and_then(|mailbox| mailbox.address.clone()),
                    can_send: mailbox.is_some_and(Mailbox::can_send),
                }
            })
            .collect())
    }

    /// Проверяет, готов ли ящик прочитанного черновика к отправке в текущем входе.
    pub async fn can_send_from_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        mailbox: Uuid,
    ) -> Result<bool, MailError> {
        validate_id(mailbox)?;
        match self.mailbox_for_send(owner, generation, mailbox).await {
            Ok(mailbox) => Ok(mailbox.can_send()),
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(_) => Ok(false),
        }
    }

    /// Читает одну страницу серверных черновиков папки или ящика.
    pub async fn list_drafts(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: MessageScope,
        limit: NonZeroU32,
        marker: Option<&DraftPageMarker>,
    ) -> Result<DraftPage, MailError> {
        let mut parameters = MessageQuery {
            scope,
            read: None,
            starred: None,
        }
        .parameters();
        parameters.push(("page_limit", limit.to_string()));
        if let Some(marker) = marker {
            if &marker.owner != owner || marker.generation != generation || marker.scope != scope {
                return Err(MailError::InvalidPageMarker);
            }
            parameters.push(("page_marker", marker.id.to_string()));
        }
        self.get(
            owner,
            generation,
            DRAFTS_PATH,
            &parameters,
            |rows: Vec<DraftRow>, marker_id| async move {
                let mut drafts = Vec::with_capacity(rows.len());
                for row in rows {
                    let draft = row.into_draft(owner)?;
                    let in_scope = match scope {
                        MessageScope::Folder(id) => draft.folder_id == id,
                        MessageScope::Mailbox(id) => draft.mailbox_id == Some(id),
                        MessageScope::WorkspaceOnly => draft.mailbox_id.is_none(),
                    };
                    if !in_scope {
                        return Err(MailError::InvalidResponse);
                    }
                    drafts.push(draft);
                }
                if marker_id.is_some_and(|id| {
                    drafts.last().map(|draft| draft.id) != Some(id)
                        || marker.is_some_and(|previous| previous.id == id)
                }) {
                    return Err(MailError::InvalidResponse);
                }
                let next = marker_id.map(|id| DraftPageMarker {
                    id,
                    owner: owner.clone(),
                    generation,
                    scope,
                });
                Ok(DraftPage { drafts, next })
            },
        )
        .await
    }

    /// Читает запись черновика, не обращаясь к коллекции отправленных писем.
    pub async fn get_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<MailDraft, MailError> {
        validate_id(id)?;
        self.get(
            owner,
            generation,
            &format!("{DRAFTS_PATH}{id}"),
            &[],
            |row: DraftRow, _| async move {
                let draft = row.into_draft(owner)?;
                if draft.id != id {
                    return Err(MailError::InvalidResponse);
                }
                Ok(draft)
            },
        )
        .await
    }

    /// Создаёт черновик в выделенной папке и сохраняет UUID при сверке или повторе.
    pub async fn create_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        folder_id: Uuid,
        fields: &DraftFields,
    ) -> Result<MailDraft, MailError> {
        validate_id(id)?;
        validate_id(folder_id)?;
        let fields = fields.normalized(id)?;
        let _guard = self.pending_writes.message(owner, generation, id)?;
        let folder = self.get_folder(owner, generation, folder_id).await?;
        if folder.kind != FolderKind::Drafts {
            return Err(MailError::Validation);
        }
        let expected = ExpectedDraft {
            id,
            folder_id,
            mailbox_id: folder.mailbox_id,
            fields: &fields,
        };
        match self.get_draft(owner, generation, id).await {
            Ok(current) if expected.matches(&current) => return Ok(current),
            Ok(_) => return Err(MailError::Conflict),
            Err(MailError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let request = CreateDraftWire {
            uuid: id,
            folder_uuid: folder_id,
            fields: fields.as_wire(),
        };
        let response = self
            .write_response(
                owner,
                generation,
                Method::POST,
                DRAFTS_PATH,
                StatusCode::CREATED,
                Some(&request),
            )
            .await;
        self.confirm_saved_draft(owner, generation, expected, response)
            .await
    }

    /// Сохраняет поля только после сверки с редакцией, которую открыл или подтвердил клиент.
    pub async fn update_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        expected_fields: &DraftFields,
        fields: &DraftFields,
    ) -> Result<MailDraft, MailError> {
        validate_id(id)?;
        let expected_fields = expected_fields.normalized(id)?;
        let fields = fields.normalized(id)?;
        let _guard = self.pending_writes.message(owner, generation, id)?;
        let current = self.get_draft(owner, generation, id).await?;
        let current_fields = current.fields.normalized(id)?;
        if current_fields == fields {
            return Ok(current);
        }
        if current_fields != expected_fields {
            return Err(MailError::Conflict);
        }
        let expected = ExpectedDraft {
            id,
            folder_id: current.folder_id,
            mailbox_id: current.mailbox_id,
            fields: &fields,
        };
        let response = self
            .write_response(
                owner,
                generation,
                Method::PUT,
                &format!("{DRAFTS_PATH}{id}"),
                StatusCode::OK,
                Some(&fields.as_wire()),
            )
            .await;
        self.confirm_saved_draft(owner, generation, expected, response)
            .await
    }

    /// Подтверждает запись по ответу сервера или точной повторной выборке.
    async fn confirm_saved_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        expected: ExpectedDraft<'_>,
        response: Result<Option<DraftRow>, MailError>,
    ) -> Result<MailDraft, MailError> {
        let uncertainty = match response {
            Ok(row) => {
                if let Some(draft) = row.and_then(|row| row.into_draft(owner).ok())
                    && expected.matches(&draft)
                {
                    return self
                        .auth
                        .with_active_generation(owner, generation, || draft)
                        .map_err(Into::into);
                }
                MailError::UnknownWrite
            }
            Err(error @ (MailError::Conflict | MailError::UnknownWrite)) => error,
            Err(error) => return Err(error),
        };
        match self.get_draft(owner, generation, expected.id).await {
            Ok(draft) if expected.matches(&draft) => Ok(draft),
            Ok(draft)
                if draft.folder_id != expected.folder_id
                    || draft.mailbox_id != expected.mailbox_id =>
            {
                Err(MailError::Conflict)
            }
            Ok(_) | Err(MailError::NotFound) => Err(uncertainty),
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Удаляет редактируемый черновик и сверяет отсутствие после потерянного ответа.
    pub async fn delete_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<(), MailError> {
        self.delete_draft_checked(owner, generation, id, None).await
    }

    /// Удаляет только ожидаемую редакцию выбранного ящика под блокировкой команды.
    pub async fn delete_draft_guarded(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        mailbox: Uuid,
        expected: &DraftFields,
    ) -> Result<(), MailError> {
        self.delete_draft_checked(owner, generation, id, Some((mailbox, expected)))
            .await
    }

    /// Проверяет редакцию перед удалением и сверяет неизвестный результат.
    async fn delete_draft_checked(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        expected: Option<(Uuid, &DraftFields)>,
    ) -> Result<(), MailError> {
        validate_id(id)?;
        let _guard = self.pending_writes.message(owner, generation, id)?;
        match self.get_draft(owner, generation, id).await {
            Ok(draft) => {
                if let Some((mailbox, fields)) = expected {
                    if draft.mailbox_id != Some(mailbox)
                        || draft.fields.normalized(id)? != fields.normalized(id)?
                    {
                        return Err(MailError::Conflict);
                    }
                }
            }
            Err(MailError::NotFound) => {
                return self.confirm_deleted_draft(owner, generation, id).await;
            }
            Err(error) => return Err(error),
        }
        match self
            .write_response::<serde_json::Value, ()>(
                owner,
                generation,
                Method::DELETE,
                &format!("{DRAFTS_PATH}{id}"),
                StatusCode::NO_CONTENT,
                None,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(MailError::NotFound | MailError::UnknownWrite) => {
                match self.get_draft(owner, generation, id).await {
                    Err(MailError::NotFound) => {
                        self.confirm_deleted_draft(owner, generation, id).await
                    }
                    Err(error @ MailError::Auth(_)) => Err(error),
                    _ => Err(MailError::UnknownWrite),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Отличает исчезнувший черновик от письма, уже переданного в очередь.
    async fn confirm_deleted_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<(), MailError> {
        match self.get_message(owner, generation, id).await {
            Ok(_) => Err(MailError::Conflict),
            Err(MailError::NotFound) => Ok(()),
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Ставит в очередь подтверждённую пользователем редакцию или возвращает итог того же UUID.
    pub async fn send_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        expected_fields: &DraftFields,
    ) -> Result<MessageDetails, MailError> {
        self.send_draft_with_guard(owner, generation, id, expected_fields, None)
            .await
    }

    /// Отправляет с устойчивым резервом после проверки полей и перед HTTP.
    pub async fn send_draft_guarded(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        expected_fields: &DraftFields,
        storage: &crate::storage::Storage,
        mailbox: Uuid,
    ) -> Result<MessageDetails, MailError> {
        self.send_draft_with_guard(
            owner,
            generation,
            id,
            expected_fields,
            Some((storage, mailbox)),
        )
        .await
    }

    /// Возвращает незавершённые отправки только для действующего владельца и поколения.
    pub fn list_pending_sends(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        storage: &crate::storage::Storage,
    ) -> Result<Vec<PendingMailSend>, MailError> {
        let reservations = self
            .auth
            .with_active_generation(owner, generation, || {
                storage.list_mail_send_reservations(owner)
            })?
            .map_err(|_| MailError::Temporary)?;
        Ok(reservations
            .into_iter()
            .map(|(mailbox_id, draft_id)| PendingMailSend {
                mailbox_id,
                draft_id,
            })
            .collect())
    }

    /// Сверяет исходящее по прежнему UUID без отправки и снимает только подтверждённый резерв.
    pub async fn check_guarded_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        storage: &crate::storage::Storage,
        mailbox: Uuid,
        id: Uuid,
    ) -> Result<DeliveryStatus, MailError> {
        validate_id(id)?;
        validate_id(mailbox)?;
        let _guard = self.pending_writes.message(owner, generation, id)?;
        Ok(self
            .reconcile_guarded_send(owner, generation, storage, mailbox, id)
            .await?
            .summary
            .delivery_status)
    }

    /// Читает подтверждение под уже занятым слотом команды этого черновика.
    async fn reconcile_guarded_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        storage: &crate::storage::Storage,
        mailbox: Uuid,
        id: Uuid,
    ) -> Result<MessageDetails, MailError> {
        let attempt = storage
            .mail_send_attempt(owner, mailbox, id)
            .map_err(|_| MailError::UnknownWrite)?;
        match self.sent_draft(owner, generation, id, Some(mailbox)).await {
            Ok(message) => {
                if let Some(attempt) = attempt.as_deref() {
                    self.release_confirmed_guard(
                        owner,
                        generation,
                        MailSendGuard {
                            storage,
                            mailbox,
                            draft: id,
                            attempt,
                        },
                    )?;
                }
                Ok(message)
            }
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Убирает резерв под блокировкой поколения, которое получило подтверждение.
    fn release_confirmed_guard(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        guard: MailSendGuard<'_>,
    ) -> Result<(), MailError> {
        self.auth
            .with_active_generation(owner, generation, || guard.finish(owner))?
    }

    /// Выполняет общую проверку отправки и при необходимости сохраняет резерв.
    async fn send_draft_with_guard(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        expected_fields: &DraftFields,
        guard: Option<(&crate::storage::Storage, Uuid)>,
    ) -> Result<MessageDetails, MailError> {
        validate_id(id)?;
        let expected_fields = expected_fields.normalized(id)?;
        let _guard = self.pending_writes.message(owner, generation, id)?;
        if let Some((storage, mailbox)) = guard
            && storage
                .mail_send_pending(owner, mailbox, id)
                .map_err(|_| MailError::UnknownWrite)?
        {
            // Сохранённый резерв переживает закрытие формы. Теперь разрешена только сверка по UUID.
            return self
                .reconcile_guarded_send(owner, generation, storage, mailbox, id)
                .await;
        }
        let draft = match self.get_draft(owner, generation, id).await {
            Ok(draft) => draft,
            Err(MailError::NotFound) => {
                return self
                    .sent_draft(owner, generation, id, guard.map(|(_, mailbox)| mailbox))
                    .await;
            }
            Err(error) => return Err(error),
        };
        // Send принимает только UUID. Сверяем последнюю редакцию до вызова команды.
        if draft.fields.normalized(id)? != expected_fields {
            return Err(MailError::Conflict);
        }
        let mailbox_id = draft.mailbox_id.ok_or(MailError::Validation)?;
        if !expected_fields.sendable() {
            return Err(MailError::Validation);
        }
        let mailbox = self.mailbox_for_send(owner, generation, mailbox_id).await?;
        if !mailbox.can_send() || mailbox.address.as_deref() != Some(draft.from_address.as_str()) {
            return Err(MailError::Validation);
        }
        if let Some(reply) = expected_fields.reply_to_id {
            let source = self.get_message(owner, generation, reply).await?;
            if source.summary.mailbox_id != Some(mailbox_id) {
                return Err(MailError::Forbidden);
            }
        }
        if guard.is_some_and(|(_, expected_mailbox)| expected_mailbox != mailbox_id) {
            return Err(MailError::Validation);
        }
        let attempt = Uuid::new_v4().to_string();
        let reservation = guard.map(|(storage, _)| MailSendGuard {
            storage,
            mailbox: mailbox_id,
            draft: id,
            attempt: &attempt,
        });
        let response = self
            .write_response_with_reservation::<MessageDetailsRow, ()>(
                owner,
                generation,
                Method::POST,
                &format!("{DRAFTS_PATH}{id}/actions/send/invoke"),
                StatusCode::OK,
                None,
                reservation,
            )
            .await;
        let uncertainty = match response {
            Ok(Some(row)) => {
                let context = owner.clone();
                let decoded =
                    tokio::task::spawn_blocking(move || row.into_details(&context, id)).await;
                self.auth.with_active_generation(owner, generation, || ())?;
                if let Ok(Ok(message)) = decoded
                    && confirms_send(&message, Some(mailbox_id))
                {
                    if let Some(reservation) = reservation {
                        self.release_confirmed_guard(owner, generation, reservation)?;
                    }
                    return Ok(message);
                }
                MailError::UnknownWrite
            }
            Ok(None) => MailError::UnknownWrite,
            Err(
                error @ (MailError::UnknownWrite
                | MailError::NotFound
                | MailError::Conflict
                | MailError::Validation),
            ) => error,
            Err(error) => return Err(error),
        };
        match self
            .sent_draft(owner, generation, id, Some(mailbox_id))
            .await
        {
            Ok(message) => {
                if let Some(reservation) = reservation {
                    self.release_confirmed_guard(owner, generation, reservation)?;
                }
                Ok(message)
            }
            Err(MailError::NotFound) => {
                // Отсутствие письма ещё не доказывает, что сервер не закончит первую отправку.
                match self.get_draft(owner, generation, id).await {
                    Err(error @ MailError::Auth(_)) => Err(error),
                    Ok(draft) if draft.mailbox_id == Some(mailbox_id) => Err(uncertainty),
                    Err(MailError::NotFound) if uncertainty == MailError::NotFound => {
                        Err(MailError::NotFound)
                    }
                    _ => Err(MailError::UnknownWrite),
                }
            }
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Читает конкретный внешний ящик под тем же IAM-контекстом.
    async fn mailbox_for_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Mailbox, MailError> {
        self.get(
            owner,
            generation,
            &format!("{MAILBOXES_PATH}{id}"),
            &[],
            |row: MailboxRow, _| async move {
                let mailbox = row.into_mailbox(owner)?.ok_or(MailError::NotFound)?;
                if mailbox.id != id {
                    return Err(MailError::InvalidResponse);
                }
                Ok(mailbox)
            },
        )
        .await
    }

    /// Возвращает только исходящее письмо, подтверждающее прежнюю команду отправки.
    async fn sent_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        mailbox: Option<Uuid>,
    ) -> Result<MessageDetails, MailError> {
        let message = self.get_message(owner, generation, id).await?;
        if confirms_send(&message, mailbox) {
            Ok(message)
        } else {
            Err(MailError::Conflict)
        }
    }
}

/// Проверяет, что сервер принял письмо или уже записал итог доставки.
fn confirms_send(message: &MessageDetails, mailbox: Option<Uuid>) -> bool {
    message.summary.mailbox_id.is_some()
        && mailbox.is_none_or(|id| message.summary.mailbox_id == Some(id))
        && matches!(
            message.summary.delivery_status,
            DeliveryStatus::Queued | DeliveryStatus::Sent | DeliveryStatus::Failed
        )
}

/// Останавливает неправильные вызовы до обращения к сети.
fn validate_id(id: Uuid) -> Result<(), MailError> {
    if id.is_nil() {
        Err(MailError::Validation)
    } else {
        Ok(())
    }
}
