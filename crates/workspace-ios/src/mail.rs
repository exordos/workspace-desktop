//! Передаёт iOS входящие и обычный текст письма через общий клиент Core.
//! Здесь выбор папки, проверка области чтения и типы для Swift.

use std::{num::NonZeroU32, sync::Arc};

use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    context::{OwnerContext, SessionGeneration},
    mail::{
        Folder, FolderKind, MailClient, MailError, MailImageRef, Mailbox, MessagePageMarker,
        MessageQuery, MessageScope, MessageSummary,
    },
};

/// Итог открытия почты после проверки каталога и загрузки первой страницы.
#[derive(uniffi::Enum)]
pub enum MobileMailInbox {
    Unconfigured,                  // Сервер подтвердил, что входящих папок нет.
    Page { page: MobileMailPage }, // Папка существует. Пустая страница означает, что писем нет.
}

/// Одна страница входящих в порядке, который вернул сервер.
#[derive(uniffi::Record)]
pub struct MobileMailPage {
    pub rows: Vec<MobileMailRow>,            // Строки текущей страницы.
    pub next: Option<Arc<MobileMailCursor>>, // None означает конец списка.
}

/// Короткие данные письма для списка.
#[derive(uniffi::Record)]
pub struct MobileMailRow {
    pub id: String,                         // UUID письма для идентификации строки.
    pub from_address: String,               // Адрес отправителя.
    pub subject: String,                    // Тема письма, может быть пустой.
    pub preview: String,                    // Начало тела в виде обычного текста.
    pub created_at: String,                 // Время создания записи в RFC 3339.
    pub sent_at: Option<String>,            // Время отправки в RFC 3339, если известно.
    pub read: bool,                         // Признак прочтения по данным сервера.
    pub folder_id: String,                  // UUID физической папки строки.
    pub mailbox_id: Option<String>,         // UUID внешнего ящика, если есть.
    pub starred: bool,                      // Признак избранного письма.
    pub message: Arc<MobileMailMessageRef>, // Ссылка для чтения письма из этой строки.
}

/// Данные для безопасного показа письма без HTML, вложений и удалённых ресурсов.
#[derive(uniffi::Record)]
pub struct MobileMailMessage {
    pub row: MobileMailRow,        // Сведения о письме на момент чтения.
    pub to_addresses: Vec<String>, // Основные получатели письма.
    pub cc_addresses: Vec<String>, // Получатели открытой копии.
    pub body: String,              // Обычный текст, подготовленный Core.
    pub safe_html: Option<String>, // Документ без сетевых ресурсов.
    pub image_refs: Vec<MobileMailImageReference>, // Источники изображений в документе.
    pub attachments: Vec<crate::mail_extended::MobileMailAttachment>, // Вложения письма.
}

/// Источник изображения с индексом в подготовленном документе.
#[derive(uniffi::Record)]
pub struct MobileMailImageReference {
    pub index: u32,                 // Индекс в атрибуте workspace-image.
    pub remote_url: Option<String>, // HTTPS-адрес, требующий согласия.
    pub inline_urn: Option<String>, // Вложение текущего письма.
}

/// Причина, по которой экран не смог прочитать почту.
#[derive(Debug, PartialEq, Eq, uniffi::Error)]
pub enum MobileMailError {
    StaleSession, // Профиль или нужное поколение входа уже закрыты.
    Denied,       // Сервис или IAM отклонил доступ.
    Unavailable,  // Сервис, сеть или ответ временно непригодны для чтения.
    NotFound,     // Письмо исчезло или покинуло папку.
    Uncertain,    // Сервер мог принять запись, требуется сверка.
    Conflict,     // Редакция изменилась на сервере.
    Unsupported,  // Форма не может сохранить все части письма.
}

impl std::fmt::Display for MobileMailError {
    /// Даёт UniFFI короткое описание без содержимого ответа или учётных данных.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for MobileMailError {}

impl From<AuthError> for MobileMailError {
    /// Различает недоступную сессию, отказ в доступе и временный сбой.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::SessionUnavailable
            | AuthError::ReauthenticationRequired
            | AuthError::Iam(IamError::ReauthenticationRequired) => Self::StaleSession,
            AuthError::Iam(IamError::InvalidCredentials) => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

impl From<MailError> for MobileMailError {
    /// Переносит классы ошибок чтения Core на границу Swift.
    fn from(error: MailError) -> Self {
        match error {
            MailError::Auth(error) => error.into(),
            MailError::Unauthorized | MailError::Forbidden => Self::Denied,
            MailError::NotFound => Self::NotFound,
            MailError::UnknownWrite => Self::Uncertain,
            MailError::Conflict => Self::Conflict,
            _ => Self::Unavailable,
        }
    }
}

/// Непрозрачный маркер продолжения списка из конкретной папки и поколения.
#[derive(uniffi::Object)]
pub struct MobileMailCursor {
    pub(super) scope: InboxScope, // Подтверждённая область предыдущей страницы.
    marker: MessagePageMarker,    // Маркер Core с исходными фильтрами.
    pub(super) query: MessageQuery, // Исходная выборка.
    previous: Vec<MessagePageMarker>, // Маркеры до текущего в этой цепочке страниц.
}

/// Неподделываемая ссылка на письмо, ранее возвращённое тому же профилю.
#[derive(uniffi::Object)]
pub struct MobileMailMessageRef {
    pub(super) scope: InboxScope, // Область страницы, на которой вернулось письмо.
    pub(super) id: Uuid,          // UUID одной строки списка.
}

/// Устанавливает границы одной операции чтения.
#[derive(Clone)]
pub(super) struct MailSession {
    pub(super) owner: OwnerContext, // Полный ключ аккаунта Workspace.
    pub(super) generation: SessionGeneration, // Поколение, выбранное экраном.
    pub(super) profile: Arc<()>,    // Привязка ссылки к экземпляру MobileAuth.
}

/// Запоминает конкретную входящую папку этой сессии, в том числе папку Workspace.
#[derive(Clone)]
pub(super) struct InboxScope {
    pub(super) session: MailSession,  // Профиль, владелец и поколение.
    pub(super) folder: Uuid,          // UUID физической папки.
    pub(super) mailbox: Option<Uuid>, // Ящик этой папки, None для папки Workspace.
}

impl InboxScope {
    /// Проверяет, что вызывающая сторона читает ссылку от текущего профиля и входа.
    pub(super) fn validate(&self, session: &MailSession) -> Result<(), MobileMailError> {
        if self.session.owner != session.owner
            || self.session.generation != session.generation
            || !Arc::ptr_eq(&self.session.profile, &session.profile)
        {
            return Err(MobileMailError::StaleSession);
        }
        Ok(())
    }

    /// Проверяет точное совпадение папки и ящика, включая отсутствие внешнего ящика.
    pub(super) fn contains(&self, row: &MessageSummary) -> bool {
        (self.folder.is_nil() || row.folder_id == self.folder) && row.mailbox_id == self.mailbox
    }

    /// Переводит строку после проверки её области и прикладывает ссылку для чтения.
    pub(super) fn row(&self, summary: MessageSummary) -> MobileMailRow {
        MobileMailRow {
            id: summary.id.to_string(),
            from_address: summary.from_address,
            subject: summary.subject,
            preview: summary.preview,
            created_at: summary.created_at,
            sent_at: summary.sent_at,
            read: summary.read,
            folder_id: summary.folder_id.to_string(),
            mailbox_id: summary.mailbox_id.map(|x| x.to_string()),
            starred: summary.starred,
            message: Arc::new(MobileMailMessageRef {
                scope: InboxScope {
                    folder: summary.folder_id,
                    ..self.clone()
                },
                id: summary.id,
            }),
        }
    }
}

/// Выбирает входящую того же приоритета, что Desktop, среди папок Inbox.
pub(super) fn select_inbox<'a>(mailboxes: &[Mailbox], folders: &'a [Folder]) -> Option<&'a Folder> {
    let inbox = |mailbox| {
        folders
            .iter()
            .find(|folder| folder.kind == FolderKind::Inbox && folder.mailbox_id == mailbox)
    };
    mailboxes
        .iter()
        .filter(|mailbox| !mailbox.disabled)
        .find_map(|mailbox| inbox(Some(mailbox.id)))
        .or_else(|| inbox(None))
        .or_else(|| mailboxes.iter().find_map(|mailbox| inbox(Some(mailbox.id))))
        .or_else(|| {
            folders
                .iter()
                .find(|folder| folder.kind == FolderKind::Inbox)
        })
}

/// Загружает каталог и первую страницу выбранной входящей папки.
pub(super) async fn load_inbox(
    client: MailClient,
    session: MailSession,
) -> Result<MobileMailInbox, MobileMailError> {
    let mailboxes = client
        .list_mailboxes(&session.owner, session.generation)
        .await?;
    let folders = client
        .list_folders(&session.owner, session.generation)
        .await?;
    let Some(folder) = select_inbox(&mailboxes, &folders) else {
        return Ok(MobileMailInbox::Unconfigured);
    };
    let scope = InboxScope {
        session,
        folder: folder.id,
        mailbox: folder.mailbox_id,
    };
    let page = load_page(&client, &scope, None).await?;
    Ok(MobileMailInbox::Page { page })
}

/// Читает продолжение списка в области, которую уже проверил MobileAuth.
pub(super) async fn load_more(
    client: MailClient,
    cursor: Arc<MobileMailCursor>,
) -> Result<MobileMailPage, MobileMailError> {
    load_page(&client, &cursor.scope, Some(&cursor)).await
}

/// Читает страницу, проверяет ящик строк и завершает список при повторе маркера.
async fn load_page(
    client: &MailClient,
    scope: &InboxScope,
    cursor: Option<&MobileMailCursor>,
) -> Result<MobileMailPage, MobileMailError> {
    let query = cursor.map_or(
        MessageQuery {
            scope: MessageScope::Folder(scope.folder),
            read: None,
            starred: None,
        },
        |c| c.query,
    );
    load_query(client, scope, query, cursor).await
}

/// Читает заданную выборку и сохраняет её фильтры в курсоре.
pub(super) async fn load_query(
    client: &MailClient,
    scope: &InboxScope,
    query: MessageQuery,
    cursor: Option<&MobileMailCursor>,
) -> Result<MobileMailPage, MobileMailError> {
    let page = client
        .list_messages(
            &scope.session.owner,
            scope.session.generation,
            query,
            NonZeroU32::new(50).unwrap(),
            cursor.map(|cursor| &cursor.marker),
        )
        .await?;
    if page.messages.iter().any(|row| !scope.contains(row)) {
        return Err(MobileMailError::Unavailable);
    }
    Ok(MobileMailPage {
        rows: page
            .messages
            .into_iter()
            .map(|summary| scope.row(summary))
            .collect(),
        next: page.next.and_then(|marker| {
            let mut previous = Vec::new();
            if let Some(cursor) = cursor {
                if cursor.previous.contains(&marker) {
                    return None;
                }
                previous.clone_from(&cursor.previous);
                previous.push(cursor.marker.clone());
            }
            Some(Arc::new(MobileMailCursor {
                scope: scope.clone(),
                marker,
                query,
                previous,
            }))
        }),
    })
}

/// Читает тело и отклоняет ответ, если письмо переместилось или изменило ящик.
pub(super) async fn load_message(
    client: MailClient,
    message: Arc<MobileMailMessageRef>,
) -> Result<MobileMailMessage, MobileMailError> {
    let scope = &message.scope;
    let mut details = client
        .get_message(&scope.session.owner, scope.session.generation, message.id)
        .await?;
    if details.summary.id != message.id || !scope.contains(&details.summary) {
        return Err(MobileMailError::NotFound);
    }
    let to_addresses = std::mem::take(&mut details.summary.to_addresses);
    let mut attachments = Vec::new();
    for urn in &details.summary.attachment_urns {
        attachments.push(
            crate::mail_extended::attachment(client.clone(), &scope.session, urn.clone()).await?,
        );
    }
    Ok(MobileMailMessage {
        row: scope.row(details.summary),
        attachments,
        to_addresses,
        cc_addresses: details.cc_addresses,
        body: details.body,
        safe_html: details.safe_html,
        image_refs: details
            .image_refs
            .into_iter()
            .enumerate()
            .map(|(index, image)| {
                let (remote_url, inline_urn) = match image {
                    MailImageRef::Remote(url) => (Some(url), None),
                    MailImageRef::Inline(urn) => (None, Some(urn)),
                };
                MobileMailImageReference {
                    index: index as u32,
                    remote_url,
                    inline_urn,
                }
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests;

/// Загружает только растровое вложение, подтверждённое текущим письмом.
pub(super) async fn load_inline_image(
    client: MailClient,
    message: Arc<MobileMailMessageRef>,
    urn: String,
) -> Result<Vec<u8>, MobileMailError> {
    let scope = &message.scope;
    let details = client
        .get_message(&scope.session.owner, scope.session.generation, message.id)
        .await?;
    if !scope.contains(&details.summary)
        || !details
            .image_refs
            .iter()
            .any(|image| matches!(image, MailImageRef::Inline(value) if value == &urn))
    {
        return Err(MobileMailError::Denied);
    }
    let attachment = client
        .attachment_metadata(&scope.session.owner, scope.session.generation, &urn)
        .await?;
    if attachment.size_bytes > 5 * 1024 * 1024
        || !matches!(
            attachment.content_type.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        )
    {
        return Err(MobileMailError::Unsupported);
    }
    let download = client
        .download_attachment(&scope.session.owner, scope.session.generation, &attachment)
        .await?;
    let bytes = download.bytes();
    let valid = match attachment.content_type.as_str() {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    };
    if !valid {
        return Err(MobileMailError::Unsupported);
    }
    Ok(bytes.to_vec())
}
