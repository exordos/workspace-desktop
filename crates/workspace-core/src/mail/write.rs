//! Выполняет команды письма и создание пользовательской папки.
//! Подтверждает изменения по ответу записи или сверяет их чтением под той же сессией.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use reqwest::{Method, StatusCode, header::ACCEPT};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::{
    DeliveryStatus, FOLDERS_PATH, Folder, FolderKind, MESSAGES_PATH, MailClient, MailError,
    MessageDetails, MessageSummary, OwnerContext, Service, SessionGeneration,
    drafts::MailSendGuard,
    https_origin,
    wire::{FolderRow, MessageDetailsRow},
};

/// Целевое изменение для одного письма.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageAction {
    Read(bool),    // True отмечает письмо прочитанным, false возвращает в непрочитанные.
    Star(bool),    // True ставит звёздочку, false снимает её.
    Move(Uuid),    // Переносит в физическую папку того же ящика.
    Trash(Uuid),   // Отправляет в корзину из ожидаемой исходной папки.
    Restore(Uuid), // Восстанавливает из ожидаемой физической папки корзины.
}

impl MessageAction {
    /// Возвращает действие, которое понимает сервер.
    fn path(self) -> &'static str {
        match self {
            Self::Read(true) => "read",
            Self::Read(false) => "unread",
            Self::Star(true) => "star",
            Self::Star(false) => "unstar",
            Self::Move(_) => "move",
            Self::Trash(_) => "trash",
            Self::Restore(_) => "restore",
        }
    }

    /// Проверяет флаг или точное назначение переноса по снимку письма.
    /// Для действий корзины дополнительно нужна актуальная папка.
    pub fn is_applied(self, message: &MessageSummary) -> bool {
        match self {
            Self::Read(read) => message.read == read,
            Self::Star(starred) => message.starred == starred,
            Self::Move(folder) => message.folder_id == folder,
            Self::Trash(_) | Self::Restore(_) => false,
        }
    }
}

/// Намерение создать папку с одним UUID на все попытки.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateFolder {
    pub id: Uuid, // Клиентский UUID для проверки результата после потери ответа.
    pub mailbox_id: Option<Uuid>, // Ящик этой папки, None для папок Workspace.
    pub name: String, // Введённое пользователем название.
}

/// Поля POST на создание пользовательской папки.
#[derive(Serialize)]
struct FolderPost<'a> {
    uuid: Uuid, // Заранее выбранный UUID, который должен вернуть сервер.
    external_account_uuid: Option<Uuid>, // Ящик или null для папок Workspace.
    kind: &'static str, // В этом срезе создаём только custom.
    name: &'a str, // Название с убранными крайними пробелами.
}

impl FolderPost<'_> {
    /// Проверяет принадлежность подтверждённой папки исходной команде.
    fn matches(&self, folder: &Folder) -> bool {
        folder.id == self.uuid
            && folder.mailbox_id == self.external_account_uuid
            && folder.kind == FolderKind::Custom
            && folder.name == self.name
    }
}

/// Поле запроса переноса, которое определяет папку назначения.
#[derive(Serialize)]
struct MovePost {
    folder_uuid: Uuid, // UUID папки того же ящика.
}

/// Отделяет команды к разным письмам и папкам даже при совпадении UUID.
#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Resource {
    Message(Uuid), // Конкретное письмо.
    Folder(Uuid),  // Создаваемая пользовательская папка.
    Mailbox(Uuid), // Внешний почтовый ящик.
}

/// Ключ ожидания результата одной операции в конкретном входе.
type WriteKey = (OwnerContext, SessionGeneration, Resource);

/// Множество ресурсов, для которых команды уже выполняются.
#[derive(Clone, Default)]
pub(super) struct PendingWrites(Arc<Mutex<HashSet<WriteKey>>>); // Общая защита всех копий MailClient.

/// Удерживает ресурс до завершения команды, в том числе при отмене обычной задачи.
pub(super) struct WriteGuard<'a> {
    pending: &'a PendingWrites, // Множество, из которого уйдёт запись.
    key: WriteKey,              // Исходный вход и ресурс.
}

impl PendingWrites {
    /// Резервирует UUID ящика до подтверждения создания подключения.
    pub(super) fn mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<WriteGuard<'_>, MailError> {
        self.start((owner.clone(), generation, Resource::Mailbox(id)))
    }

    /// Резервирует UUID письма, который сохраняется при переходе черновика в отправку.
    pub(super) fn message(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<WriteGuard<'_>, MailError> {
        self.start((owner.clone(), generation, Resource::Message(id)))
    }

    /// Резервирует один ресурс до подтверждения или ошибки.
    fn start(&self, key: WriteKey) -> Result<WriteGuard<'_>, MailError> {
        if !self.0.lock().unwrap().insert(key.clone()) {
            return Err(MailError::Busy);
        }
        Ok(WriteGuard { pending: self, key })
    }
}

impl Drop for WriteGuard<'_> {
    /// Позволяет начать следующую команду после завершения предыдущей.
    fn drop(&mut self) {
        self.pending.0.lock().unwrap().remove(&self.key);
    }
}

/// Проверяет физическую папку назначения по данным API.
pub fn can_move_message(message: &MessageSummary, folder: &Folder) -> bool {
    message.folder_id != folder.id
        && message.mailbox_id == folder.mailbox_id
        && (folder.kind != FolderKind::Trash || message.delivery_status != DeliveryStatus::Queued)
}

impl MailClient {
    /// Возвращает одну папку по UUID для сверки переноса или создания.
    pub async fn get_folder(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Folder, MailError> {
        self.get(
            owner,
            generation,
            &format!("{FOLDERS_PATH}{id}"),
            &[],
            |row: FolderRow, _| async move {
                let folder = row.into_folder(owner)?;
                if folder.id != id {
                    return Err(MailError::InvalidResponse);
                }
                Ok(folder)
            },
        )
        .await
    }

    /// Меняет флаг или расположение письма с проверкой его папки и ящика.
    pub async fn change_message(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        action: MessageAction,
    ) -> Result<MessageDetails, MailError> {
        self.change_message_in_scope(owner, generation, id, None, action)
            .await
    }

    /// Применяет действие только к письму, которое ещё находится в исходной папке экрана.
    pub async fn change_message_from_folder(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        folder: Uuid,
        action: MessageAction,
    ) -> Result<MessageDetails, MailError> {
        if folder.is_nil() {
            return Err(MailError::Validation);
        }
        self.change_message_in_scope(owner, generation, id, Some(folder), action)
            .await
    }

    /// Проверяет письмо под общим резервом записи и проводит одну команду.
    async fn change_message_in_scope(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        origin: Option<Uuid>,
        action: MessageAction,
    ) -> Result<MessageDetails, MailError> {
        if id.is_nil()
            || matches!(action, MessageAction::Move(folder) | MessageAction::Trash(folder) | MessageAction::Restore(folder) if folder.is_nil())
        {
            return Err(MailError::Validation);
        }
        let _guard = self.pending_writes.message(owner, generation, id)?;
        // Повтор всегда начинается с чтения. Предыдущая попытка могла уже примениться.
        let existing = self.get_message(owner, generation, id).await?;
        if origin.is_some_and(|folder| folder != existing.summary.folder_id) {
            return Err(MailError::Conflict);
        }
        let trash = match action {
            MessageAction::Trash(source) => Some((source, true)),
            MessageAction::Restore(source) => Some((source, false)),
            _ => None,
        };
        if let Some((source, into_trash)) = trash {
            return self
                .change_trash_state(owner, generation, existing, source, into_trash)
                .await;
        }
        if action.is_applied(&existing.summary) {
            return Ok(existing);
        }
        let body = if let MessageAction::Move(folder_uuid) = action {
            let folder = self.get_folder(owner, generation, folder_uuid).await?;
            if !can_move_message(&existing.summary, &folder) {
                return Err(MailError::Validation);
            }
            Some(MovePost { folder_uuid })
        } else {
            None
        };
        let confirms = |message: &MessageDetails| {
            message.summary.mailbox_id == existing.summary.mailbox_id
                && action.is_applied(&message.summary)
        };
        match self
            .post_message(owner, generation, id, action.path(), body.as_ref())
            .await
        {
            Ok(message) if confirms(&message) => return Ok(message),
            Ok(_) | Err(MailError::UnknownWrite) => {}
            Err(error) => return Err(error),
        }
        match self.get_message(owner, generation, id).await {
            Ok(message) if confirms(&message) => Ok(message),
            Err(error @ MailError::Auth(_)) => Err(error),
            _ => Err(MailError::UnknownWrite),
        }
    }

    /// Отправляет в корзину или восстанавливает с проверкой ожидаемой исходной папки.
    async fn change_trash_state(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        existing: MessageDetails,
        source: Uuid,
        into_trash: bool,
    ) -> Result<MessageDetails, MailError> {
        let initial = &existing.summary;
        let folder = self
            .current_message_folder(owner, generation, initial)
            .await?;
        if (folder.kind == FolderKind::Trash) == into_trash {
            return Ok(existing);
        }
        if folder.id != source {
            return Err(MailError::Conflict);
        }
        if initial.delivery_status == DeliveryStatus::Queued {
            return Err(MailError::Validation);
        }
        let action = if into_trash {
            MessageAction::Trash(source)
        } else {
            MessageAction::Restore(source)
        };
        let result = self
            .post_message::<()>(owner, generation, initial.id, action.path(), None)
            .await;
        let unchanged_restore = match result {
            Ok(message) if message.summary.mailbox_id == initial.mailbox_id => {
                if !into_trash && message.summary.folder_id == source {
                    // Ответ мог устареть, пока другой клиент восстанавливал письмо.
                    true
                } else {
                    match self
                        .current_message_folder(owner, generation, &message.summary)
                        .await
                    {
                        Ok(folder) if (folder.kind == FolderKind::Trash) == into_trash => {
                            return Ok(message);
                        }
                        Err(error @ MailError::Auth(_)) => return Err(error),
                        _ => false,
                    }
                }
            }
            Ok(_) | Err(MailError::UnknownWrite) => false,
            Err(error) => return Err(error),
        };
        let message = match self.get_message(owner, generation, initial.id).await {
            Ok(message) if message.summary.mailbox_id == initial.mailbox_id => message,
            Err(error @ MailError::Auth(_)) => return Err(error),
            _ => return Err(MailError::UnknownWrite),
        };
        match self
            .current_message_folder(owner, generation, &message.summary)
            .await
        {
            Ok(folder) if (folder.kind == FolderKind::Trash) == into_trash => Ok(message),
            // У импортированного письма в корзине может не быть папки для восстановления.
            Ok(folder) if unchanged_restore && folder.id == source => Err(MailError::Validation),
            Err(error @ MailError::Auth(_)) => Err(error),
            _ => Err(MailError::UnknownWrite),
        }
    }

    /// Удаляет письмо из указанной корзины и сверяет отсутствие после сбоя ответа.
    pub async fn delete_trashed_message(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        trash_folder_id: Uuid,
    ) -> Result<(), MailError> {
        if id.is_nil() || trash_folder_id.is_nil() {
            return Err(MailError::Validation);
        }
        let _guard = self.pending_writes.message(owner, generation, id)?;
        let existing = match self.get_message(owner, generation, id).await {
            Ok(message) => message,
            Err(MailError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        if existing.summary.folder_id != trash_folder_id {
            return Err(MailError::Conflict);
        }
        let folder = self
            .current_message_folder(owner, generation, &existing.summary)
            .await?;
        if folder.kind != FolderKind::Trash
            || existing.summary.delivery_status == DeliveryStatus::Queued
        {
            return Err(MailError::Validation);
        }
        let result = self
            .write_response::<serde_json::Value, ()>(
                owner,
                generation,
                Method::DELETE,
                &format!("{MESSAGES_PATH}{id}"),
                StatusCode::NO_CONTENT,
                None,
            )
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(MailError::UnknownWrite | MailError::NotFound) => {
                match self.get_message(owner, generation, id).await {
                    Err(MailError::NotFound) => Ok(()),
                    Err(error @ MailError::Auth(_)) => Err(error),
                    Ok(current) if current.summary.folder_id != trash_folder_id => {
                        Err(MailError::Conflict)
                    }
                    _ => Err(MailError::UnknownWrite),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Проверяет, что подтверждённая физическая папка принадлежит тому же ящику.
    async fn current_message_folder(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        message: &MessageSummary,
    ) -> Result<Folder, MailError> {
        let folder = self
            .get_folder(owner, generation, message.folder_id)
            .await?;
        if folder.mailbox_id != message.mailbox_id {
            return Err(MailError::InvalidResponse);
        }
        Ok(folder)
    }

    /// Читает подтверждение команды без повторной записи и проверяет текущий вход.
    async fn post_message<B: Serialize>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        action: &str,
        body: Option<&B>,
    ) -> Result<MessageDetails, MailError> {
        let path = format!("{MESSAGES_PATH}{id}/actions/{action}/invoke");
        let row = self
            .post::<MessageDetailsRow, _>(owner, generation, &path, StatusCode::OK, body)
            .await?;
        let context = owner.clone();
        let decoded = tokio::task::spawn_blocking(move || row.into_details(&context, id))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(MailError::UnknownWrite);
        self.auth
            .with_active_generation(owner, generation, || decoded)?
    }

    /// Создаёт пользовательскую папку и подтверждает создание по прежнему UUID.
    pub async fn create_folder(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        folder: &CreateFolder,
    ) -> Result<Folder, MailError> {
        let name = folder.name.trim();
        if folder.id.is_nil()
            || name.is_empty()
            || name.chars().count() > 256
            || folder.mailbox_id.is_some_and(|id| id.is_nil())
        {
            return Err(MailError::Validation);
        }
        let _guard =
            self.pending_writes
                .start((owner.clone(), generation, Resource::Folder(folder.id)))?;
        let request = FolderPost {
            uuid: folder.id,
            external_account_uuid: folder.mailbox_id,
            kind: "custom",
            name,
        };
        match self.get_folder(owner, generation, folder.id).await {
            Ok(existing) if request.matches(&existing) => return Ok(existing),
            Ok(_) => return Err(MailError::Conflict),
            Err(MailError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let uncertainty = match self
            .post::<FolderRow, _>(
                owner,
                generation,
                FOLDERS_PATH,
                StatusCode::CREATED,
                Some(&request),
            )
            .await
        {
            Ok(row) => {
                if let Ok(created) = row.into_folder(owner)
                    && request.matches(&created)
                {
                    self.auth.with_active_generation(owner, generation, || ())?;
                    return Ok(created);
                }
                MailError::UnknownWrite
            }
            Err(error @ (MailError::Conflict | MailError::UnknownWrite)) => error,
            Err(error) => return Err(error),
        };
        match self.get_folder(owner, generation, folder.id).await {
            Ok(created) if request.matches(&created) => Ok(created),
            Ok(_) => Err(MailError::Conflict),
            Err(error @ MailError::Auth(_)) => Err(error),
            Err(MailError::NotFound) => Err(uncertainty),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Делает одну попытку POST и классифицирует ответ, не читая текст серверной ошибки.
    async fn post<T: DeserializeOwned, B: Serialize>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        path: &str,
        expected: StatusCode,
        body: Option<&B>,
    ) -> Result<T, MailError> {
        self.write_response(owner, generation, Method::POST, path, expected, body)
            .await?
            .ok_or(MailError::UnknownWrite)
    }

    /// Отправляет одну команду и проверяет поколение после ответа с JSON или без тела.
    pub(super) async fn write_response<T: DeserializeOwned, B: Serialize>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        method: Method,
        path: &str,
        expected: StatusCode,
        body: Option<&B>,
    ) -> Result<Option<T>, MailError> {
        self.write_response_with_reservation(owner, generation, method, path, expected, body, None)
            .await
    }

    /// Сохраняет резерв перед отправкой и снимает при явном отказе сервера на этот запрос.
    pub(super) async fn write_response_with_reservation<T: DeserializeOwned, B: Serialize>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        method: Method,
        path: &str,
        expected: StatusCode,
        body: Option<&B>,
        reservation: Option<MailSendGuard<'_>>,
    ) -> Result<Option<T>, MailError> {
        let op_id = Uuid::new_v4();
        log::debug!(
            "event=mail_write_started op_id={op_id} account={} generation={} path={path}",
            owner.account_id.0,
            generation.0
        );
        let result = async {
            let token = self
                .auth
                .access_token_for_generation(owner, Service::Mail, generation)
                .await?;
            let mut url = https_origin(&owner.server).ok_or(MailError::InvalidResponse)?;
            url.set_path(path);
            let mut request = self
                .writer
                .request(method, url)
                .header(ACCEPT, "application/json")
                .bearer_auth(token);
            if let Some(body) = body {
                request = request.json(body);
            }
            let request = request.build().map_err(|_| MailError::InvalidResponse)?;
            // После подготовки запроса и до первого ожидания HTTP сохраняем резерв исходного входа.
            self.auth.with_active_generation(owner, generation, || {
                reservation.map_or(Ok(()), |guard| guard.reserve(owner))
            })??;
            let outcome = async {
                let response = self
                    .writer
                    .execute(request)
                    .await
                    .map_err(|_| MailError::UnknownWrite)?;
                let status = response.status();
                if matches!(
                    status,
                    StatusCode::UNAUTHORIZED
                        | StatusCode::FORBIDDEN
                        | StatusCode::BAD_REQUEST
                        | StatusCode::UNPROCESSABLE_ENTITY
                        | StatusCode::TOO_MANY_REQUESTS
                ) && let Some(guard) = reservation
                {
                    // Явный отказ завершает именно этот POST, даже если вход уже сменился.
                    guard.finish(owner)?;
                }
                match status {
                    StatusCode::NO_CONTENT if expected == StatusCode::NO_CONTENT => Ok(None),
                    status if status == expected => response
                        .json()
                        .await
                        .map(Some)
                        .map_err(|_| MailError::UnknownWrite),
                    StatusCode::UNAUTHORIZED => Err(MailError::Unauthorized),
                    StatusCode::FORBIDDEN => Err(MailError::Forbidden),
                    StatusCode::NOT_FOUND => Err(MailError::NotFound),
                    StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                        Err(MailError::Validation)
                    }
                    StatusCode::CONFLICT => Err(MailError::Conflict),
                    StatusCode::TOO_MANY_REQUESTS => Err(MailError::Temporary),
                    _ => Err(MailError::UnknownWrite),
                }
            }
            .await;
            self.auth
                .with_active_generation(owner, generation, || outcome)?
        }
        .await;
        match &result {
            Ok(_) => log::debug!("event=mail_write_finished op_id={op_id} result=response"),
            Err(error) => log::debug!("event=mail_write_finished op_id={op_id} result={error}"),
        }
        result
    }
}
