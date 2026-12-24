//! Даёт почтовому разделу ящики, папки, страницы списка и отдельные письма.
//! Здесь находятся модели и чтение с проверкой сессии. Изменения описаны в write, формат сервера в wire.

mod attachments;
mod body;
mod drafts;
mod events;
mod inline;
mod mailboxes;
mod reply;
mod wire;
mod write;

pub use attachments::{
    MAX_MAIL_ATTACHMENT_BYTES, MAX_MAIL_DOWNLOAD_BYTES, MailAttachment, MailAttachmentDownload,
};
pub use drafts::{
    DraftBody, DraftFields, DraftMailbox, DraftPage, DraftPageMarker, MailDraft, PendingMailSend,
};
pub(crate) use events::decode_change;
pub use events::{MailChange, MailChangeKind, MailResource};
pub use inline::{MailInlineError, MailInlineRaster, MailInlineSource, MailMessageLocation};
pub use mailboxes::{ConnectMailbox, MailboxConnection, MailboxEndpoint, MailboxTls};
pub use reply::{MailSender, ReplyMode, reply_fields};
pub use write::{CreateFolder, MessageAction, can_move_message};

use std::{future::Future, num::NonZeroU32};

use reqwest::{Certificate, Client, StatusCode, header::ACCEPT};
use serde::de::DeserializeOwned;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    workspace_direct::{WorkspaceRoute, https_origin},
};

use self::wire::{FolderRow, MailboxRow, MessageDetailsRow, MessageRow};
use self::write::PendingWrites;

const MAILBOXES_PATH: &str = "/api/workspace/v1/external_accounts/";
const FOLDERS_PATH: &str = "/api/workspace/v1/mail/folders/";
const MESSAGES_PATH: &str = "/api/workspace/v1/mail/messages/";
const PAGINATION_MARKER: &str = "X-Pagination-Marker";

/// Представляет подключённый почтовый ящик одного аккаунта Workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mailbox {
    pub id: Uuid,                          // Идентификатор внешнего подключения.
    pub provider: String,                  // Имя поставщика, например imap_smtp.
    pub address: Option<String>,           // Адрес ящика, если поставщик вернул email.
    pub status: MailboxStatus,             // Состояние подключения по данным сервера.
    pub disabled: bool,                    // Ящик отключён и сохраняет импортированные данные.
    pub error_description: Option<String>, // Детали ошибки, если их вернул сервер.
}

/// Состояние синхронизации, которое сообщает сервер почтового ящика.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailboxStatus {
    New,     // Сервер ещё не начал синхронизацию.
    Syncing, // Сервер синхронизирует данные ящика.
    Active,  // Подключение готово к работе.
    Error,   // Сервер сообщает об ошибке подключения.
    Unknown, // Сервер вернул новое состояние.
}

impl Mailbox {
    /// Проверяет, готов ли подключённый IMAP/SMTP-ящик отправлять письма.
    pub fn can_send(&self) -> bool {
        self.provider == "imap_smtp"
            && self.status == MailboxStatus::Active
            && !self.disabled
            && self
                .address
                .as_deref()
                .is_some_and(|email| !email.trim().is_empty())
    }
}

/// Папка почты с актуальным на момент запроса счётчиком.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Folder {
    pub id: Uuid,                 // Идентификатор папки для чтения списка.
    pub mailbox_id: Option<Uuid>, // Внешний ящик, None означает папку самого Workspace.
    pub name: String,             // Название папки, заданное на сервере.
    pub kind: FolderKind,         // Назначение папки, заданное на сервере.
    pub unread_count: u64,        // Количество непрочитанных писем по данным сервера.
}

/// Серверный счётчик непрочитанного во входящих одного аккаунта Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InboxSummary {
    pub unread_count: u64, // Сумма счётчиков физически существующих папок Inbox.
}

/// Назначение папки, объявленное Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FolderKind {
    Archive, // Архив.
    Custom,  // Пользовательская папка.
    Drafts,  // Папка черновиков, где могут лежать импортированные письма.
    Inbox,   // Входящие письма.
    Sent,    // Отправленные письма.
    Spam,    // Нежелательные письма.
    Trash,   // Корзина.
    Unknown, // Сервер вернул новый вид папки.
}

/// Выбирает область, в которой сервер ищет письма для списка.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageScope {
    Folder(Uuid),  // Одна папка независимо от привязки к ящику.
    Mailbox(Uuid), // Все папки одного внешнего ящика.
    WorkspaceOnly, // Письма без привязки к внешнему ящику.
}

/// Задаёт область и признаки писем для серверной выборки.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MessageQuery {
    pub scope: MessageScope, // Папка, внешний ящик или почта без внешнего ящика.
    pub read: Option<bool>,  // None оставляет и прочитанные, и непрочитанные письма.
    pub starred: Option<bool>, // None оставляет и отмеченные, и неотмеченные письма.
}

/// Продолжает ровно ту выборку и сессию, в которой сервер вернул маркер.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MessagePageMarker {
    id: Uuid,                      // UUID последнего письма предыдущей страницы.
    owner: OwnerContext,           // Аккаунт Workspace, которому принадлежит результат.
    generation: SessionGeneration, // Вход, в котором началась выборка.
    query: MessageQuery,           // Область и фильтры исходной выборки.
    outgoing: bool,                // Продолжение списка исходящих.
}

/// Одна страница писем в порядке сервера и необязательное продолжение.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MessagePage {
    pub messages: Vec<MessageSummary>, // Строки списка в полученном порядке.
    pub next: Option<MessagePageMarker>, // None означает, что сервер не дал продолжения.
}

/// Данные письма, которые нужны списку без открытия тела.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MessageSummary {
    pub id: Uuid,                        // Идентификатор письма для открытия карточки.
    pub folder_id: Uuid,                 // Папка, где письмо находится сейчас.
    pub mailbox_id: Option<Uuid>,        // Внешний ящик, None для письма самого Workspace.
    pub from_address: String,            // Адрес отправителя, если он известен серверу.
    pub to_addresses: Vec<String>,       // Основные получатели письма.
    pub subject: String,                 // Тема письма, может быть пустой.
    pub created_at: String,              // Время создания записи в формате RFC 3339.
    pub sent_at: Option<String>,         // Время отправки в формате RFC 3339, если известно.
    pub read: bool,                      // Письмо отмечено прочитанным.
    pub starred: bool,                   // Письмо отмечено звёздочкой.
    pub delivery_status: DeliveryStatus, // Состояние доставки по данным сервера.
    pub attachment_urns: Vec<String>,    // Идентификаторы файлов в Workspace.
    pub preview: String,                 // Начало тела письма обычным текстом, если оно есть.
}

/// Состояние доставки письма в Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryStatus {
    Draft,    // Сервер пометил письмо как черновик.
    Queued,   // Исходящее ждёт результата отправки.
    Sent,     // SMTP подтвердил отправку.
    Failed,   // Сервер сообщает об ошибке доставки.
    Received, // Входящее письмо.
    Unknown,  // Сервер вернул новый статус доставки.
}

/// Письмо с адресатами и обычным текстом для экрана чтения.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MessageDetails {
    pub summary: MessageSummary,   // Те же сведения, которые доступны списку.
    pub cc_addresses: Vec<String>, // Получатели открытой копии письма.
    pub bcc_addresses: Vec<String>, // Получатели скрытой копии, если их вернул сервер.
    pub reply_to_id: Option<Uuid>, // Исходное письмо Workspace, если есть связь.
    pub body: String,              // Обычный текст или текст, извлечённый из HTML.
    pub has_html: bool,            // Письмо содержит HTML-часть.
    pub safe_html: Option<String>, // Подготовленный документ без внешних ресурсов.
    pub image_refs: Vec<MailImageRef>, // Изображения, найденные в подготовленном документе.
}

/// Источник изображения для локальной подстановки в очищенный документ.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MailImageRef {
    Inline(String), // URN вложения этого письма.
    Remote(String), // HTTPS-адрес, требующий разрешения пользователя.
}

/// Причины, по которым почта не смогла прочитать данные или завершить команду.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum MailError {
    #[error(transparent)]
    Auth(#[from] AuthError), // IAM не выдал токен или исходная сессия уже не активна.
    #[error("the mail API did not accept the session token")]
    Unauthorized, // Сервер вернул 401 для действующей сессии.
    #[error("access to the mail API resource is denied")]
    Forbidden, // Сервер отказал в доступе к операции или объекту.
    #[error("the mail API resource was not found")]
    NotFound, // Письмо или продолжение выборки больше недоступно.
    #[error("the mail API is temporarily unavailable")]
    Temporary, // Сбой сети или временный ответ, запрос можно повторить.
    #[error("unexpected response from the mail API")]
    InvalidResponse, // Ответ нарушает формат или область запроса.
    #[error("mail page marker does not match this request")]
    InvalidPageMarker, // Маркер получен с другим фильтром или в другой сессии.
    #[error("could not configure the mail HTTPS client")]
    TransportSetup, // Ошибка настройки клиента или доверенного сертификата.
    #[error("the mail change did not pass validation")]
    Validation, // Сервер или Core отклонил поля команды.
    #[error("the mail change conflicts with existing data")]
    Conflict, // Название уже занято или ресурс изменился.
    #[error("another change to the same mail resource is in progress")]
    Busy, // Предыдущая команда ещё сверяет результат.
    #[error("the mail change could not be confirmed")]
    UnknownWrite, // Команда могла примениться, но итог пока нельзя подтвердить.
}

/// Читает и меняет почту по HTTPS с токеном текущей сессии IAM.
#[derive(Clone)]
pub struct MailClient {
    auth: Auth,     // Владеет сессиями и выдаёт токены для указанного поколения.
    client: Client, // Переиспользует HTTPS-соединения без переходов по редиректам.
    writer: Client, // Отправляет POST без автоматического повтора.
    pending_writes: PendingWrites, // Разделяет ожидающие команды по входу и ресурсу.
}

impl MailClient {
    /// Создаёт почтовый клиент для системного сетевого маршрута.
    pub fn new(auth: Auth) -> Result<Self, MailError> {
        Self::with_route(auth, &WorkspaceRoute::default())
    }

    /// Создаёт клиент с сетевым маршрутом текущего профиля Workspace.
    pub fn with_route(auth: Auth, route: &WorkspaceRoute) -> Result<Self, MailError> {
        Self::build(auth, route, None)
    }

    /// Создаёт клиент для изолированной среды с одним доверенным DER-сертификатом.
    pub fn with_private_ca(auth: Auth, private_ca: &[u8]) -> Result<Self, MailError> {
        let certificate =
            Certificate::from_der(private_ca).map_err(|_| MailError::TransportSetup)?;
        Self::build(auth, &WorkspaceRoute::default(), Some(certificate))
    }

    /// Собирает клиент с общей политикой HTTPS для сервисов Workspace.
    fn build(
        auth: Auth,
        route: &WorkspaceRoute,
        certificate: Option<Certificate>,
    ) -> Result<Self, MailError> {
        let client = route
            .https(certificate.clone())
            .map_err(|_| MailError::TransportSetup)?
            .build()
            .map_err(|_| MailError::TransportSetup)?;
        let writer = route
            .https(certificate)
            .map_err(|_| MailError::TransportSetup)?
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| MailError::TransportSetup)?;
        Ok(Self {
            auth,
            client,
            writer,
            pending_writes: PendingWrites::default(),
        })
    }

    /// Возвращает все доступные подключения с возможностью mail, включая отключённые.
    pub async fn list_mailboxes(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<Mailbox>, MailError> {
        self.get(
            owner,
            generation,
            MAILBOXES_PATH,
            &[],
            |rows: Vec<MailboxRow>, _| async move {
                rows.into_iter()
                    .map(|row| row.into_mailbox(owner))
                    .filter_map(Result::transpose)
                    .collect()
            },
        )
        .await
    }

    /// Возвращает все папки аккаунта Workspace и их серверные счётчики.
    pub async fn list_folders(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<Folder>, MailError> {
        self.get(
            owner,
            generation,
            FOLDERS_PATH,
            &[],
            |rows: Vec<FolderRow>, _| async move {
                rows.into_iter().map(|row| row.into_folder(owner)).collect()
            },
        )
        .await
    }

    /// Суммирует серверные счётчики входящих без загрузки тел или всей истории писем.
    pub async fn inbox_summary(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<InboxSummary, MailError> {
        self.get(
            owner,
            generation,
            FOLDERS_PATH,
            &[("kind", "inbox".into())],
            |rows: Vec<FolderRow>, marker| async move {
                if marker.is_some() {
                    return Err(MailError::InvalidResponse);
                }
                let mut unread_count = 0u64;
                let mut folders = std::collections::HashSet::new();
                for row in rows {
                    let folder = row.into_folder(owner)?;
                    if folder.kind != FolderKind::Inbox || !folders.insert(folder.id) {
                        return Err(MailError::InvalidResponse);
                    }
                    unread_count = unread_count
                        .checked_add(folder.unread_count)
                        .ok_or(MailError::InvalidResponse)?;
                }
                Ok(InboxSummary { unread_count })
            },
        )
        .await
    }

    /// Читает страницу писем. Передайте None для первой страницы или после смены фильтра.
    pub async fn list_messages(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        query: MessageQuery,
        limit: NonZeroU32,
        marker: Option<&MessagePageMarker>,
    ) -> Result<MessagePage, MailError> {
        self.list_messages_filtered(owner, generation, query, limit, marker, false)
            .await
    }

    /// Читает только письма в очереди или с ошибкой выбранного ящика.
    pub async fn list_outgoing_messages(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        mailbox: Uuid,
        limit: NonZeroU32,
        marker: Option<&MessagePageMarker>,
    ) -> Result<MessagePage, MailError> {
        let query = MessageQuery {
            scope: MessageScope::Mailbox(mailbox),
            read: None,
            starred: None,
        };
        self.list_messages_filtered(owner, generation, query, limit, marker, true)
            .await
    }

    /// Проверяет область и тип выборки при продолжении страницы.
    async fn list_messages_filtered(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        query: MessageQuery,
        limit: NonZeroU32,
        marker: Option<&MessagePageMarker>,
        outgoing: bool,
    ) -> Result<MessagePage, MailError> {
        let mut parameters = query.parameters();
        if outgoing {
            parameters.push((
                "q",
                "delivery_status = \"queued\" OR delivery_status = \"failed\"".to_owned(),
            ));
        }
        parameters.push(("page_limit", limit.to_string()));
        if let Some(marker) = marker {
            if &marker.owner != owner
                || marker.generation != generation
                || marker.query != query
                || marker.outgoing != outgoing
            {
                return Err(MailError::InvalidPageMarker);
            }
            parameters.push(("page_marker", marker.id.to_string()));
        }
        self.get(
            owner,
            generation,
            MESSAGES_PATH,
            &parameters,
            |rows: Vec<MessageRow>, next| async move {
                let messages = rows
                    .into_iter()
                    .map(|row| {
                        let message = row.into_summary(owner)?;
                        if !query.matches(&message)
                            || (outgoing
                                && !matches!(
                                    message.delivery_status,
                                    DeliveryStatus::Queued | DeliveryStatus::Failed
                                ))
                        {
                            return Err(MailError::InvalidResponse);
                        }
                        Ok(message)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if next.is_some_and(|id| {
                    Some(id) != messages.last().map(|message| message.id)
                        || marker.is_some_and(|previous| previous.id == id)
                }) {
                    return Err(MailError::InvalidResponse);
                }
                let next = next.map(|id| MessagePageMarker {
                    id,
                    owner: owner.clone(),
                    generation,
                    query,
                    outgoing,
                });
                Ok(MessagePage { messages, next })
            },
        )
        .await
    }

    /// Открывает письмо по UUID без изменения отметки прочтения.
    pub async fn get_message(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<MessageDetails, MailError> {
        self.get(
            owner,
            generation,
            &format!("{MESSAGES_PATH}{id}"),
            &[],
            |row: MessageDetailsRow, _| async move {
                let owner = owner.clone();
                // Полное HTML-письмо может быть большим и разбираться дольше сетевого ответа.
                tokio::task::spawn_blocking(move || row.into_details(&owner, id))
                    .await
                    .map_err(|_| MailError::Temporary)?
            },
        )
        .await
    }

    /// Выполняет чтение в заданной сессии и проверяет её перед выдачей результата.
    async fn get<T: DeserializeOwned, R, Conversion: Future<Output = Result<R, MailError>>>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        path: &str,
        query: &[(&str, String)],
        convert: impl FnOnce(T, Option<Uuid>) -> Conversion,
    ) -> Result<R, MailError> {
        let op_id = Uuid::new_v4();
        log::debug!(
            "event=mail_read_started op_id={op_id} account={} generation={} path={path}",
            owner.account_id.0,
            generation.0,
        );
        let result = async {
            let token = self
                .auth
                .access_token_for_generation(owner, Service::Mail, generation)
                .await?;
            let result = self.get_json(owner, path, query, &token).await;
            self.auth.with_active_generation(owner, generation, || ())?;
            let (row, marker) = result?;
            let result = convert(row, marker).await;
            // Преобразование HTML может занять время. Проверяем сессию и после него.
            self.auth
                .with_active_generation(owner, generation, || result)?
        }
        .await;
        match &result {
            Ok(_) => log::debug!("event=mail_read_finished op_id={op_id} result=ok"),
            Err(error) => log::debug!("event=mail_read_finished op_id={op_id} result={error}"),
        }
        result
    }

    /// Читает JSON и маркер продолжения без раскрытия серверного текста ошибки.
    async fn get_json<T: DeserializeOwned>(
        &self,
        owner: &OwnerContext,
        path: &str,
        query: &[(&str, String)],
        token: &str,
    ) -> Result<(T, Option<Uuid>), MailError> {
        let mut url = https_origin(&owner.server).ok_or(MailError::InvalidResponse)?;
        url.set_path(path);
        let response = self
            .client
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .query(query)
            .send()
            .await
            .map_err(|error| {
                if error.is_builder() {
                    MailError::InvalidResponse
                } else {
                    MailError::Temporary
                }
            })?;
        check_status(response.status())?;
        let marker = response
            .headers()
            .get(PAGINATION_MARKER)
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|raw| Uuid::parse_str(raw).ok())
                    .filter(|id| !id.is_nil())
                    .ok_or(MailError::InvalidResponse)
            })
            .transpose()?;
        let value = response.json().await.map_err(|error| {
            if error.is_decode() {
                MailError::InvalidResponse
            } else {
                MailError::Temporary
            }
        })?;
        Ok((value, marker))
    }
}

impl MessageQuery {
    /// Переводит выборку в параметры Workspace API.
    fn parameters(self) -> Vec<(&'static str, String)> {
        let scope = match self.scope {
            MessageScope::Folder(id) => ("folder_uuid", id.to_string()),
            MessageScope::Mailbox(id) => ("external_account_uuid", id.to_string()),
            MessageScope::WorkspaceOnly => ("q", "external_account_uuid = null".to_owned()),
        };
        let mut parameters = vec![scope];
        parameters.extend(self.read.map(|read| ("read", read.to_string())));
        parameters.extend(self.starred.map(|starred| ("starred", starred.to_string())));
        parameters
    }

    /// Проверяет, что строка из ответа соответствует запрошенной области и фильтрам.
    fn matches(self, message: &MessageSummary) -> bool {
        let matches_scope = match self.scope {
            MessageScope::Folder(id) => id == message.folder_id,
            MessageScope::Mailbox(id) => Some(id) == message.mailbox_id,
            MessageScope::WorkspaceOnly => message.mailbox_id.is_none(),
        };
        matches_scope
            && self.read.is_none_or(|read| read == message.read)
            && self
                .starred
                .is_none_or(|starred| starred == message.starred)
    }
}

/// Переводит HTTP-статус в ошибку, которую может обработать экран.
fn check_status(status: StatusCode) -> Result<(), MailError> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED => Err(MailError::Unauthorized),
        StatusCode::FORBIDDEN => Err(MailError::Forbidden),
        StatusCode::NOT_FOUND => Err(MailError::NotFound),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Err(MailError::Temporary),
        status if status.is_server_error() => Err(MailError::Temporary),
        _ => Err(MailError::InvalidResponse),
    }
}
