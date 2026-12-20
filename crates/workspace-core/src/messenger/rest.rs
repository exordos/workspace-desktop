//! Работает с HTTPS API мессенджера: читает настройки, журнал и историю, отправляет сообщения.
//! Также разбирает общий формат событий, который используют HTTP и WebSocket.

mod activity_messages;
mod archive;
mod creation;
mod drafts;
mod folders;
mod fragments;
mod history_read;
mod key_lifecycle;
mod key_service;
#[cfg(test)]
mod mail_events_tests;
mod message_actions;
pub(super) mod mutations;
mod own_profile;
mod protected_drafts;
mod reactions;
mod read_boundary;
mod self_chat;
pub(super) mod sidebar;
mod sidebar_actions;
pub(super) mod stickers;
mod summary_settings;
mod upload;

use std::{
    collections::HashSet,
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
};

use futures::StreamExt;
use reqwest::{Certificate, Client, RequestBuilder, StatusCode, Url, header::ACCEPT};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    auth::Auth,
    context::{OwnerContext, SessionGeneration},
    directory::normalize_avatar_reference,
    mail,
    runtime::SourceError,
    storage::{
        Cursor, FolderChange, HistoryChange, HistoryEdge, HistoryMessage, HistoryMetadata,
        HistoryScope, HistoryTime, KeyServicePayload, Message, MessageBody, MessagePlacement,
        PreparedSendBody,
    },
    sync::{AvatarUpdate, Event},
    workspace_direct::{WorkspaceRoute, https_origin},
};

use super::OrganizationSettings;
use super::catalog::CatalogCounts;
use super::details::{DetailsError, SidebarChange, StreamNotificationMode, TopicNotificationMode};
use super::history::OpenHistoryError;
use super::send::{DirectSendError, MarkdownOrigin, SendError};
use crate::storage::PreparedSend;

const MESSAGES_PATH: &str = "/api/workspace/v1/messenger/messages/";
const WINDOW_LIMIT: &str = "50";
const EPOCH_PATH: &str = "/api/workspace/v1/epoch/";
const EVENTS_PATH: &str = "/api/workspace/v1/events/";
const SERVER_SETTINGS_PATH: &str = "/api/workspace/v1/messenger/server_settings";
const ALL_CHATS_FOLDER_ID: &str = "00000000-0000-0000-0000-000000000000";
const ALL_CHATS_PATH: &str =
    "/api/workspace/v1/messenger/folders/00000000-0000-0000-0000-000000000000";
pub(super) const STREAMS_PATH: &str = "/api/workspace/v1/messenger/streams";
pub(super) const TOPICS_PATH: &str = "/api/workspace/v1/messenger/stream_topics";
pub(super) const PAGE_LIMIT: usize = 100;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;

/// HTTP-клиенты для чтения и однократной отправки сообщений.
pub(super) struct RestClient {
    read: Client, // Клиент для чтения журнала и истории.
    send: Client, // Клиент отправки с полностью отключёнными повторами.
}

/// Содержимое одного ответа, прочитанное с ограничением памяти.
pub(super) struct BoundedPageResponse {
    pub(super) status: StatusCode,                // HTTP-статус ответа.
    pub(super) pagination_marker: Option<String>, // Маркер следующей страницы, если сервер его прислал.
    pub(super) pagination_limit: Option<String>,  // Фактический лимит страницы из заголовка.
    pub(super) body: Option<Vec<u8>>, // None означает не-200 ответ или превышение лимита.
}

/// Читает ответ запроса с ограничением размера, сохраняя статус и маркер страницы.
async fn read_bounded_response(
    request: RequestBuilder,
    max_bytes: usize,
) -> Result<BoundedPageResponse, SourceError> {
    let response = request.send().await.map_err(request_error)?;
    let status = response.status();
    let pagination_marker = response
        .headers()
        .get("X-Pagination-Marker")
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()
        .map_err(|_| SourceError::InvalidResponse)?;
    let pagination_limit = response
        .headers()
        .get("X-Pagination-Limit")
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
    let body = if status == StatusCode::OK {
        read_bounded_body(response, max_bytes).await?
    } else {
        None
    };
    Ok(BoundedPageResponse {
        status,
        pagination_marker,
        pagination_limit,
        body,
    })
}

/// Читает тело потоком и прекращает чтение сразу после превышения лимита.
pub(super) async fn read_bounded_body(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, SourceError> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Ok(None);
    }
    let mut body = Vec::with_capacity(max_bytes.min(64 * 1024));
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(request_error)?;
        if chunk.len() > max_bytes.saturating_sub(body.len()) {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

impl RestClient {
    /// Читает одно сообщение и принимает его только при совпадении владельца и маршрута.
    pub(super) async fn lookup_prepared(
        &self,
        owner: &OwnerContext,
        token: &str,
        snapshot: &PreparedSend,
    ) -> Result<HistoryMessage, SendError> {
        let mut url = workspace_origin(owner).map_err(|_| SendError::InvalidInput)?;
        let author = Uuid::parse_str(&owner.user_id).map_err(|_| SendError::InvalidInput)?;
        if snapshot.public_id
            != Uuid::new_v5(
                &snapshot.topic_id,
                snapshot.canonical_id.to_string().as_bytes(),
            )
        {
            return Err(SendError::InvalidInput);
        }
        url.set_path(&format!("{MESSAGES_PATH}{}", snapshot.public_id));
        let response = self
            .send
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| SendError::Unknown)?;
        if response.status() != StatusCode::OK {
            return Err(SendError::Unknown);
        }
        let row: WireHistoryMessage = response.json().await.map_err(|_| SendError::Unknown)?;
        if row.uuid != snapshot.public_id
            || row.stream_uuid != snapshot.stream_id
            || row.topic_uuid != snapshot.topic_id
            || row.author_uuid != author
            || (snapshot.body.markdown().is_none()
                && check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())
                    .is_err())
        {
            return Err(SendError::Unknown);
        }
        row.into_history(owner, snapshot.stream_id)
            .map_err(|_| SendError::Unknown)?
            .filter(|message| snapshot.body.matches_message(&message.body))
            .ok_or(SendError::Unknown)
    }

    /// Выполняет ровно одну попытку отправки снимка и разбирает ответ сервера.
    pub(super) async fn post_prepared(
        &self,
        owner: &OwnerContext,
        token: &str,
        snapshot: &PreparedSend,
    ) -> Result<HistoryMessage, SendError> {
        let mut url = workspace_origin(owner).map_err(|_| SendError::InvalidInput)?;
        if snapshot.public_id
            != Uuid::new_v5(
                &snapshot.topic_id,
                snapshot.canonical_id.to_string().as_bytes(),
            )
        {
            return Err(SendError::InvalidInput);
        }
        url.set_path(MESSAGES_PATH);
        if matches!(&snapshot.body, PreparedSendBody::Markdown(text) if super::encryption::fragments::has_protected_draft(text))
        {
            let stream = self
                .stream_access(owner, token, snapshot.stream_id)
                .await
                .map_err(|_| SendError::InvalidInput)?;
            if stream.check_plain_send().is_err()
                || stream.markdown_origin(owner) != MarkdownOrigin::External
            {
                return Err(SendError::InvalidInput);
            }
        }
        if matches!(&snapshot.body, PreparedSendBody::Markdown(text) if super::forward::has_forwarded_fragment(text))
        {
            let scope = HistoryScope {
                stream_id: snapshot.stream_id,
                topic_id: Some(snapshot.topic_id),
            };
            match self.fragment_send_topic(owner, token, scope).await {
                Ok(topic_id) if topic_id == snapshot.topic_id => {}
                Err(DirectSendError::Source(SourceError::Temporary)) => {
                    return Err(SendError::Unknown);
                }
                _ => return Err(SendError::InvalidInput),
            }
        }
        let payload = match &snapshot.body {
            PreparedSendBody::Markdown(text) => {
                serde_json::json!({"kind": "markdown", "content": text})
            }
            PreparedSendBody::Encrypted {
                key_id, ciphertext, ..
            } => encrypted_payload(*key_id, ciphertext),
        };
        let response = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&serde_json::json!({
                "uuid": snapshot.canonical_id,
                "stream_uuid": snapshot.stream_id,
                "topic_uuid": snapshot.topic_id,
                "payload": payload,
            }))
            .send()
            .await
            .map_err(|_| SendError::Unknown)?;
        let status = response.status();
        // Тайм-аут и ошибки сервера не доказывают, что запись не состоялась.
        if status.is_client_error()
            && status != StatusCode::REQUEST_TIMEOUT
            && status != StatusCode::TOO_MANY_REQUESTS
        {
            return Err(SendError::Rejected(status.as_u16()));
        }
        if status != StatusCode::CREATED {
            return Err(SendError::Unknown);
        }
        let row: WireHistoryMessage = response.json().await.map_err(|_| SendError::Unknown)?;
        if row.uuid != snapshot.public_id
            || (snapshot.body.markdown().is_none()
                && check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())
                    .is_err())
        {
            return Err(SendError::Unknown);
        }
        // Маршрут ответа сохраняем как пришёл: сообщение могло быть перенесено.
        let stream = row.stream_uuid;
        row.into_history(owner, stream)
            .map_err(|_| SendError::Unknown)?
            .filter(|message| snapshot.body.matches_message(&message.body))
            .ok_or(SendError::Unknown)
    }

    /// Выполняет один POST исходного снимка опроса и сверяет автора и точную тему.
    pub(super) async fn post_poll(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        token: &str,
        snapshot: &super::send::PreparedPoll,
    ) -> Result<HistoryMessage, SendError> {
        let mut url = workspace_origin(owner).map_err(|_| SendError::InvalidInput)?;
        if snapshot.public_id
            != Uuid::new_v5(
                &snapshot.topic_id,
                snapshot.canonical_id.to_string().as_bytes(),
            )
            || snapshot.payload.get("kind").and_then(Value::as_str) != Some("poll")
        {
            return Err(SendError::InvalidInput);
        }
        url.set_path(MESSAGES_PATH);
        let request = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&serde_json::json!({
                "uuid": snapshot.canonical_id,
                "stream_uuid": snapshot.stream_id,
                "topic_uuid": snapshot.topic_id,
                "payload": snapshot.payload,
            }))
            .send();
        let mut request = pin!(request);
        let response = poll_fn(|context| {
            match auth.with_active_generation(owner, generation, || request.as_mut().poll(context))
            {
                Ok(Poll::Ready(Ok(response))) => Poll::Ready(Ok(response)),
                Ok(Poll::Ready(Err(_))) => Poll::Ready(Err(SendError::Unknown)),
                Ok(Poll::Pending) => Poll::Pending,
                Err(_) => Poll::Ready(Err(SendError::InvalidInput)),
            }
        })
        .await?;
        let status = response.status();
        if status.is_client_error()
            && status != StatusCode::REQUEST_TIMEOUT
            && status != StatusCode::TOO_MANY_REQUESTS
        {
            return Err(SendError::Rejected(status.as_u16()));
        }
        if status != StatusCode::CREATED {
            return Err(SendError::Unknown);
        }
        let row: WireHistoryMessage = response.json().await.map_err(|_| SendError::Unknown)?;
        row.into_poll_receipt(owner, snapshot)
    }

    /// Создаёт HTTPS-клиент с тайм-аутами и запретом перенаправлений.
    pub(super) fn new(private_ca: Option<&[u8]>) -> Result<Self, SourceError> {
        Self::with_route(private_ca, &WorkspaceRoute::default())
    }

    /// Использует заданный маршрут для чтения и отправки по HTTPS.
    pub(super) fn with_route(
        private_ca: Option<&[u8]>,
        route: &WorkspaceRoute,
    ) -> Result<Self, SourceError> {
        Ok(Self {
            read: Self::client(private_ca, false, route)?,
            send: Self::client(private_ca, true, route)?,
        })
    }

    /// Настраивает TLS и при необходимости запрещает даже внутренние повторы транспорта.
    fn client(
        private_ca: Option<&[u8]>,
        no_retry: bool,
        route: &WorkspaceRoute,
    ) -> Result<Client, SourceError> {
        let certificate = private_ca
            .map(Certificate::from_der)
            .transpose()
            .map_err(|_| SourceError::InvalidResponse)?;
        let mut builder = route.https(certificate);
        if no_retry {
            builder = builder.retry(reqwest::retry::never());
        }
        builder.build().map_err(|_| SourceError::Temporary)
    }

    /// Читает ссылку регистрации из публичных настроек, доступных до входа.
    pub(super) async fn registration_url(
        &self,
        server: &str,
    ) -> Result<Option<String>, SourceError> {
        let settings = self.public_settings(server).await?;
        Ok(settings
            .get("registration_url")
            .and_then(Value::as_str)
            .and_then(registration_target))
    }

    /// Принимает только успешный ответ Workspace с непустым названием организации.
    pub(super) async fn organization_settings(
        &self,
        server: &str,
    ) -> Result<OrganizationSettings, SourceError> {
        let settings = self.public_settings(server).await?;
        if settings.get("result").and_then(Value::as_str) != Some("success") {
            return Err(SourceError::InvalidResponse);
        }
        let name = settings
            .get("realm_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or(SourceError::InvalidResponse)?;
        Ok(OrganizationSettings {
            name: name.to_owned(),
        })
    }

    /// Читает публичную конфигурацию организации без передачи токена.
    pub(super) async fn public_settings(&self, server: &str) -> Result<Value, SourceError> {
        let mut url = https_origin(server).ok_or(SourceError::InvalidResponse)?;
        url.set_path(SERVER_SETTINGS_PATH);
        get_json(self.read.get(url).header(ACCEPT, "application/json")).await
    }

    /// Получает текущую позицию журнала, с которой начинается первый запуск.
    pub(super) async fn current_cursor(
        &self,
        owner: &OwnerContext,
        access_token: &str,
    ) -> Result<Cursor, SourceError> {
        let epoch: Epoch = get_json(self.request(owner, access_token, EPOCH_PATH)?).await?;
        epoch.into_cursor()
    }

    /// Загружает готовый счётчик системной папки «Все чаты» из контекста токена.
    pub(super) async fn unread_snapshot(
        &self,
        owner: &OwnerContext,
        access_token: &str,
    ) -> Result<u32, SourceError> {
        let folder: WireFolder =
            get_json(self.request(owner, access_token, ALL_CHATS_PATH)?).await?;
        folder.into_count(owner)
    }

    /// Читает все страницы каталога по маркерам продолжения от сервера.
    pub(super) async fn collection<T: DeserializeOwned>(
        &self,
        owner: &OwnerContext,
        token: &str,
        path: &str,
    ) -> Result<Vec<T>, SourceError> {
        self.filtered_collection(owner, token, path, &[]).await
    }

    /// Сохраняет заданный фильтр при переходе ко всем страницам ресурса.
    async fn filtered_collection<T: DeserializeOwned>(
        &self,
        owner: &OwnerContext,
        token: &str,
        path: &str,
        filters: &[(&str, &str)],
    ) -> Result<Vec<T>, SourceError> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut marker: Option<String> = None;
        loop {
            let mut request = self
                .request(owner, token, path)?
                .query(&[("page_limit", PAGE_LIMIT)])
                .query(filters);
            if let Some(marker) = &marker {
                request = request.query(&[("page_marker", marker)]);
            }
            let response = request.send().await.map_err(request_error)?;
            check_status(response.status())?;
            marker = response
                .headers()
                .get("X-Pagination-Marker")
                .map(|value| value.to_str().map(str::to_owned))
                .transpose()
                .map_err(|_| SourceError::InvalidResponse)?;
            let mut page: Vec<T> = response.json().await.map_err(request_error)?;
            rows.append(&mut page);
            let Some(next) = &marker else {
                return Ok(rows);
            };
            if next.is_empty() || !seen.insert(next.clone()) {
                return Err(SourceError::InvalidResponse);
            }
        }
    }

    /// Читает один пакет последних сообщений по повторяющимся параметрам uuid.
    pub(super) async fn sidebar_messages(
        &self,
        owner: &OwnerContext,
        token: &str,
        ids: &[Uuid],
    ) -> Result<Vec<Value>, SourceError> {
        let mut query = vec![
            ("project_id", owner.project_id.clone()),
            ("page_limit", ids.len().to_string()),
        ];
        query.extend(ids.iter().map(|id| ("uuid", id.to_string())));
        get_json(self.request(owner, token, MESSAGES_PATH)?.query(&query)).await
    }

    /// Проверяет разговор и тему, затем возвращает область разрешённого уведомления.
    pub(super) async fn notification_scope(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        incoming: &IncomingMessage,
        markdown: Option<&str>,
    ) -> Result<Option<HistoryScope>, SourceError> {
        let Some(markdown) = markdown else {
            return Ok(None);
        };
        let stream_path = format!("{STREAMS_PATH}/{}", incoming.stream);
        let stream: WireStream = get_json(self.request(owner, access_token, &stream_path)?).await?;
        if !stream.matches(owner, incoming) {
            return Err(SourceError::InvalidResponse);
        }
        if stream.is_archived
            || (stream.private
                && stream.direct_user_uuid.as_deref().and_then(parse_uuid) != Some(incoming.author))
        {
            return Ok(None);
        }
        let topic_path = format!("{TOPICS_PATH}/{}", incoming.topic);
        let topic: WireTopic = get_json(self.request(owner, access_token, &topic_path)?).await?;
        if !topic.matches(owner, incoming.stream, incoming.topic) {
            return Err(SourceError::InvalidResponse);
        }
        Ok(notification_scope_for(&stream, &topic, incoming, markdown))
    }

    /// Повторно проверяет тип и доступность разговора при открытии уведомления.
    pub(super) async fn check_notification_access(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
    ) -> Result<(), OpenHistoryError> {
        let stream = self.stream_access(owner, token, scope.stream_id).await?;
        if stream.is_archived
            || stream.private != scope.topic_id.is_none()
            || (stream.private && !stream.is_direct())
        {
            return Err(OpenHistoryError::AccessLost);
        }
        if let Some(topic_id) = scope.topic_id {
            self.check_topic_access(owner, token, scope.stream_id, topic_id)
                .await?;
        }
        Ok(())
    }

    /// Подтверждает, что личный разговор виден владельцу токена.
    pub(super) async fn check_direct_access(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
    ) -> Result<(), OpenHistoryError> {
        self.direct_stream(owner, token, stream).await?;
        Ok(())
    }

    /// Читает сведения о личном разговоре и проверяет владельца токена.
    async fn direct_stream(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
    ) -> Result<WireStream, OpenHistoryError> {
        let row = self.stream_access(owner, token, stream).await?;
        if !row.is_direct() {
            return Err(OpenHistoryError::AccessLost);
        }
        Ok(row)
    }

    /// Читает сведения о стриме и сверяет его UUID и владельца.
    async fn stream_access(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
    ) -> Result<WireStream, OpenHistoryError> {
        let row: WireStream = self
            .access_row(owner, token, &format!("{STREAMS_PATH}/{stream}"))
            .await?;
        if parse_uuid(&row.uuid) != Some(stream)
            || !matches_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())
        {
            return Err(SourceError::InvalidResponse.into());
        }
        Ok(row)
    }

    /// Разрешает обычный текст в теме лички по умолчанию.
    pub(super) async fn direct_send_topic(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
    ) -> Result<Uuid, DirectSendError> {
        self.direct_markdown_target(owner, token, stream)
            .await
            .map(|(topic, _)| topic)
    }

    /// Читает ту же тему лички и определяет происхождение Markdown.
    pub(super) async fn direct_markdown_target(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
    ) -> Result<(Uuid, MarkdownOrigin), DirectSendError> {
        let row = self.direct_stream(owner, token, stream).await?;
        row.check_plain_send()?;
        row.default_topic_uuid
            .as_ref()
            .and_then(Value::as_str)
            .and_then(parse_uuid)
            .filter(|topic| !topic.is_nil())
            .map(|topic| (topic, row.markdown_origin(owner)))
            .ok_or(DirectSendError::TopicUnavailable)
    }

    /// Проверяет явную тему разговора или сохранённую цель отправки.
    pub(super) async fn check_send_topic(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
        topic: Uuid,
        queued: bool,
    ) -> Result<(), DirectSendError> {
        self.check_markdown_topic(owner, token, stream, topic, queued)
            .await
            .map(|_| ())
    }

    /// Проверяет обычную отправку и сообщает происхождение того же стрима.
    pub(super) async fn check_markdown_topic(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
        topic: Uuid,
        queued: bool,
    ) -> Result<(MarkdownOrigin, bool), DirectSendError> {
        if topic.is_nil() {
            return Err(DirectSendError::TopicUnavailable);
        }
        let topic = self.topic_access(owner, token, stream, topic).await?;
        // Проверяем шифрование после чтения темы, прямо перед записью или отправкой.
        let row = self.stream_access(owner, token, stream).await?;
        let direct = row.is_direct();
        if row.direct_user_uuid.is_some() && !direct {
            return Err(SourceError::InvalidResponse.into());
        }
        // Старые ответы для уже сохранённой личной отправки могли не повторять владельца.
        if !queued || !direct {
            check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())?;
            check_explicit_owner(
                owner,
                topic.project_id.as_deref(),
                topic.user_uuid.as_deref(),
            )?;
        }
        row.check_plain_send()?;
        let origin = row.markdown_origin(owner);
        let poll_allowed = !direct
            && row.source_name.as_deref() == Some("native")
            && !row.is_archived
            && row.encryption == Some(Value::Bool(false));
        match topic.is_done {
            Some(false) => Ok((origin, poll_allowed)),
            Some(true) => Err(DirectSendError::TopicClosed),
            None if direct => Ok((origin, false)),
            None => Err(SourceError::InvalidResponse.into()),
        }
    }

    /// Подтверждает принадлежность и защищённый режим цели перед работой с локальным ключом.
    pub(super) async fn encrypted_send_target(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
    ) -> Result<(Uuid, Uuid), DirectSendError> {
        let stream = self.stream_access(owner, token, scope.stream_id).await?;
        check_explicit_owner(
            owner,
            stream.project_id.as_deref(),
            stream.user_uuid.as_deref(),
        )?;
        if stream.is_archived {
            return Err(DirectSendError::AccessLost);
        }
        if stream.source_name.as_deref() != Some("native")
            || stream.encryption != Some(Value::Bool(true))
        {
            return Err(DirectSendError::EncryptionUnavailable);
        }
        let direct = stream.is_direct();
        if stream.direct_user_uuid.is_some() && !direct {
            return Err(SourceError::InvalidResponse.into());
        }
        let default_topic = stream
            .default_topic_uuid
            .as_ref()
            .and_then(Value::as_str)
            .and_then(parse_uuid);
        let topic_id = scope
            .topic_id
            .or(default_topic.filter(|_| direct))
            .filter(|id| !id.is_nil())
            .ok_or(DirectSendError::TopicUnavailable)?;
        let topic = self
            .topic_access(owner, token, scope.stream_id, topic_id)
            .await?;
        check_explicit_owner(
            owner,
            topic.project_id.as_deref(),
            topic.user_uuid.as_deref(),
        )?;
        match topic.is_done {
            Some(false) => {}
            Some(true) => return Err(DirectSendError::TopicClosed),
            None if direct => {}
            None => return Err(SourceError::InvalidResponse.into()),
        }
        let current = stream
            .current_encryption_key_uuid
            .as_ref()
            .and_then(Value::as_str)
            .and_then(parse_uuid)
            .filter(|id| !id.is_nil())
            .ok_or(DirectSendError::EncryptionUnavailable)?;
        Ok((topic_id, current))
    }

    /// Подтверждает, что тема нужного стрима видна владельцу токена.
    pub(super) async fn check_topic_access(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
        topic: Uuid,
    ) -> Result<(), OpenHistoryError> {
        self.topic_access(owner, token, stream, topic).await?;
        Ok(())
    }

    /// Читает тему и сверяет её адрес с контекстом запроса.
    async fn topic_access(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream: Uuid,
        topic: Uuid,
    ) -> Result<WireTopic, OpenHistoryError> {
        let row: WireTopic = self
            .access_row(owner, token, &format!("{TOPICS_PATH}/{topic}"))
            .await?;
        if !row.matches(owner, stream, topic) {
            return Err(SourceError::InvalidResponse.into());
        }
        Ok(row)
    }

    /// Читает отдельную запись и отличает потерю доступа от других ошибок REST.
    async fn access_row<T: DeserializeOwned>(
        &self,
        owner: &OwnerContext,
        token: &str,
        path: &str,
    ) -> Result<T, OpenHistoryError> {
        let request = self.request(owner, token, path)?;
        let response = request.send().await.map_err(request_error)?;
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            return Err(OpenHistoryError::AccessLost);
        }
        check_status(response.status())?;
        Ok(response.json().await.map_err(request_error)?)
    }

    /// Повторно проверяет доступ к выбранной области после ошибки сообщения.
    pub(super) async fn check_history_scope(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
    ) -> Result<(), OpenHistoryError> {
        match scope.topic_id {
            Some(topic) => {
                self.check_topic_access(owner, token, scope.stream_id, topic)
                    .await
            }
            None => {
                self.check_direct_access(owner, token, scope.stream_id)
                    .await
            }
        }
    }

    /// Проверяет, что целевое сообщение ещё доступно в этом разговоре.
    pub(super) async fn history_anchor(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        anchor: Uuid,
    ) -> Result<HistoryMessage, OpenHistoryError> {
        self.history_anchor_row(owner, token, Some(scope), anchor)
            .await?
            .into_history(owner, scope.stream_id)?
            .ok_or(OpenHistoryError::MessageMissing)
    }

    /// Читает оригинал для превью на экране с обязательным подтверждением его владельца.
    pub(super) async fn presentation_anchor(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: Option<HistoryScope>,
        anchor: Uuid,
    ) -> Result<HistoryMessage, OpenHistoryError> {
        self.history_anchor_row(owner, token, scope, anchor)
            .await?
            .into_presentation(owner)?
            .ok_or(OpenHistoryError::MessageMissing)
    }

    /// Подтверждает явную проекцию точной темы оригинала для прочтения вне открытой ленты.
    pub(super) async fn check_presentation_topic(
        &self,
        owner: &OwnerContext,
        token: &str,
        stream_id: Uuid,
        topic_id: Uuid,
    ) -> Result<(), OpenHistoryError> {
        let topic = self.topic_access(owner, token, stream_id, topic_id).await?;
        check_explicit_owner(
            owner,
            topic.project_id.as_deref(),
            topic.user_uuid.as_deref(),
        )?;
        Ok(())
    }

    /// Подтверждает разговор и сохраняет точную тему для открытия сообщения.
    pub(super) async fn presentation_scope(
        &self,
        owner: &OwnerContext,
        token: &str,
        message: &HistoryMessage,
    ) -> Result<HistoryScope, OpenHistoryError> {
        let stream = self.stream_access(owner, token, message.stream_id).await?;
        check_explicit_owner(
            owner,
            stream.project_id.as_deref(),
            stream.user_uuid.as_deref(),
        )?;
        if stream.is_archived || (stream.direct_user_uuid.is_some() && !stream.is_direct()) {
            return Err(OpenHistoryError::AccessLost);
        }
        Ok(HistoryScope {
            stream_id: message.stream_id,
            topic_id: Some(message.topic_id),
        })
    }

    /// Загружает точное размещение сообщения и проверяет его до разбора тела.
    async fn history_anchor_row(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: Option<HistoryScope>,
        anchor: Uuid,
    ) -> Result<WireHistoryMessage, OpenHistoryError> {
        let request = self.request(owner, token, &format!("{MESSAGES_PATH}{anchor}"))?;
        let response = request.send().await.map_err(request_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => {
                // API скрывает недоступные сообщения за 404. Перечитываем доступ к чату.
                if let Some(scope) = scope {
                    self.check_history_scope(owner, token, scope).await?;
                }
                return Err(OpenHistoryError::MessageMissing);
            }
            StatusCode::FORBIDDEN => return Err(OpenHistoryError::AccessLost),
            status => check_status(status)?,
        }
        let row: WireHistoryMessage = response.json().await.map_err(request_error)?;
        if row.uuid != anchor
            || scope.is_some_and(|scope| {
                row.stream_uuid != scope.stream_id
                    || scope.topic_id.is_some_and(|topic| row.topic_uuid != topic)
            })
        {
            return Err(OpenHistoryError::MessageMissing);
        }
        Ok(row)
    }

    /// Читает соседние страницы по публичному UUID и сохраняет маркер каждого края.
    pub(super) async fn anchor_pages(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        anchor: Uuid,
    ) -> Result<(HistoryPage, HistoryPage), OpenHistoryError> {
        tokio::try_join!(
            self.anchor_page(owner, token, scope, anchor, "desc"),
            self.anchor_page(owner, token, scope, anchor, "asc")
        )
    }

    /// Запрашивает страницу с одной стороны от сообщения.
    async fn anchor_page(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        anchor: Uuid,
        direction: &str,
    ) -> Result<HistoryPage, OpenHistoryError> {
        let response = self
            .history_page_request(owner, token, scope, direction)?
            .query(&[("page_marker", anchor)])
            .send()
            .await
            .map_err(request_error)?;
        match response.status() {
            StatusCode::FORBIDDEN => return Err(OpenHistoryError::AccessLost),
            StatusCode::NOT_FOUND => {
                self.check_history_scope(owner, token, scope).await?;
                return Err(OpenHistoryError::MessageMissing);
            }
            status => check_status(status)?,
        }
        Ok(self
            .decode_history_page(response, owner, token, scope)
            .await?)
    }

    /// Запрашивает страницу от конца истории или от маркера старого края.
    pub(super) async fn descending_page(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        marker: Option<&str>,
    ) -> Result<HistoryPage, OpenHistoryError> {
        let request = self.history_page_request(owner, token, scope, "desc")?;
        let request = match marker {
            Some(marker) => request.query(&[("page_marker", marker)]),
            None => request,
        };
        let response = request.send().await.map_err(request_error)?;
        match response.status() {
            StatusCode::FORBIDDEN => return Err(OpenHistoryError::AccessLost),
            StatusCode::NOT_FOUND if marker.is_some() => {
                return Err(OpenHistoryError::MessageMissing);
            }
            StatusCode::NOT_FOUND => return Err(OpenHistoryError::AccessLost),
            status => check_status(status)?,
        }
        Ok(self
            .decode_history_page(response, owner, token, scope)
            .await?)
    }

    /// Запрашивает следующую страницу от маркера нового края.
    pub(super) async fn ascending_page(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        marker: &str,
    ) -> Result<HistoryPage, OpenHistoryError> {
        let response = self
            .history_page_request(owner, token, scope, "asc")?
            .query(&[("page_marker", marker)])
            .send()
            .await
            .map_err(request_error)?;
        match response.status() {
            StatusCode::FORBIDDEN => return Err(OpenHistoryError::AccessLost),
            StatusCode::NOT_FOUND => return Err(OpenHistoryError::MessageMissing),
            status => check_status(status)?,
        }
        Ok(self
            .decode_history_page(response, owner, token, scope)
            .await?)
    }

    /// Собирает запрос страницы для стрима или отдельной темы.
    fn history_page_request(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
        direction: &str,
    ) -> Result<RequestBuilder, SourceError> {
        let request = self.request(owner, token, MESSAGES_PATH)?.query(&[
            ("stream_uuid", scope.stream_id.to_string().as_str()),
            ("page_limit", WINDOW_LIMIT),
            ("sort_key", "created_at"),
            ("sort_dir", direction),
        ]);
        Ok(match scope.topic_id {
            Some(topic) => request.query(&[("topic_uuid", topic)]),
            None => request,
        })
    }

    /// Читает маркер и проверяет область каждой строки перед сохранением.
    async fn decode_history_page(
        &self,
        response: reqwest::Response,
        owner: &OwnerContext,
        token: &str,
        scope: HistoryScope,
    ) -> Result<HistoryPage, SourceError> {
        let edge = match response.headers().get("X-Pagination-Marker") {
            None => HistoryEdge::End,
            Some(marker) => HistoryEdge::More(
                marker
                    .to_str()
                    .ok()
                    .filter(|value| !value.is_empty())
                    .ok_or(SourceError::InvalidResponse)?
                    .to_owned(),
            ),
        };
        let rows: Vec<WireHistoryMessage> = response.json().await.map_err(request_error)?;
        let mut messages: Vec<_> = rows
            .into_iter()
            .filter_map(|row| {
                if scope.topic_id.is_some_and(|topic| row.topic_uuid != topic) {
                    return Some(Err(SourceError::InvalidResponse));
                }
                row.into_history(owner, scope.stream_id).transpose()
            })
            .collect::<Result<_, _>>()?;
        self.hydrate_own_reactions(owner, token, &mut messages)
            .await;
        Ok(HistoryPage { messages, edge })
    }

    /// Загружает одну страницу; при превышении лимита тела уменьшает запрос без сдвига позиции.
    pub(super) async fn page(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        after: &Cursor,
        page_limit: &mut usize,
    ) -> Result<Vec<Event>, SourceError> {
        validate_cursor(after)?;
        loop {
            let request = self.page_request(owner, access_token, after, *page_limit)?;
            let response = read_bounded_response(request, MAX_PAGE_BYTES).await?;
            check_status(response.status)?;
            let Some(body) = response.body else {
                if *page_limit == 1 {
                    return Err(SourceError::InvalidResponse);
                }
                *page_limit = (*page_limit / 2).max(1);
                continue;
            };
            let wire: Vec<Value> =
                serde_json::from_slice(&body).map_err(|_| SourceError::InvalidResponse)?;
            if wire.len() > *page_limit {
                return Err(SourceError::InvalidResponse);
            }
            return decode_page(wire, owner, after);
        }
    }

    /// Добавляет к запросу позицию журнала и текущий предел размера страницы.
    fn page_request(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        after: &Cursor,
        page_limit: usize,
    ) -> Result<RequestBuilder, SourceError> {
        validate_cursor(after)?;
        Ok(self.request(owner, access_token, EVENTS_PATH)?.query(&[
            ("epoch_version>", after.epoch_version.to_string()),
            ("epoch_generation", after.epoch_generation.clone()),
            ("page_limit", page_limit.to_string()),
        ]))
    }

    /// Получает ограниченный ответ REST для журналов и снимков аккаунтов.
    pub(super) async fn bounded_page_response(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        path: &str,
        query: &[(&str, String)],
        max_bytes: usize,
    ) -> Result<BoundedPageResponse, SourceError> {
        let request = self.request(owner, access_token, path)?.query(query);
        read_bounded_response(request, max_bytes).await
    }

    /// Готовит POST с токеном Workspace и без внутренних повторов транспорта.
    pub(super) fn external_account_create_request(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<RequestBuilder, SourceError> {
        Ok(self
            .single_mutation_request(reqwest::Method::POST, owner, access_token, path)?
            .json(body))
    }

    /// Готовит PUT без повторов и перенаправлений, сетевой вызов выполняет владелец команды.
    pub(super) fn single_put_request(
        &self,
        owner: &OwnerContext,
        token: &str,
        path: &str,
        payload: impl Serialize,
    ) -> Result<RequestBuilder, SourceError> {
        Ok(self
            .single_mutation_request(reqwest::Method::PUT, owner, token, path)?
            .json(&payload))
    }

    /// Готовит DELETE без тела, повторов и перенаправлений.
    pub(super) fn single_delete_request(
        &self,
        owner: &OwnerContext,
        token: &str,
        path: &str,
    ) -> Result<RequestBuilder, SourceError> {
        self.single_mutation_request(reqwest::Method::DELETE, owner, token, path)
    }

    /// Настраивает общий клиент для разовой записи по адресу Workspace.
    fn single_mutation_request(
        &self,
        method: reqwest::Method,
        owner: &OwnerContext,
        token: &str,
        path: &str,
    ) -> Result<RequestBuilder, SourceError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(path);
        Ok(self
            .send
            .request(method, url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token))
    }

    /// Запрашивает полный оригинал напрямую. Отказ доступа возвращается без чтения тела.
    pub(super) async fn media_download(
        &self,
        owner: &OwnerContext,
        token: &str,
        file_id: Uuid,
    ) -> Result<Option<reqwest::Response>, SourceError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!(
            "/api/workspace/v1/messenger/files/{file_id}/actions/download"
        ));
        let response = self
            .read
            .get(url)
            .header(ACCEPT, "*/*")
            .bearer_auth(token)
            .send()
            .await
            .map_err(request_error)?;
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            return Ok(None);
        }
        check_status(response.status())?;
        Ok(Some(response))
    }

    /// Собирает GET-запрос к серверу владельца и добавляет токен доступа.
    fn request(
        &self,
        owner: &OwnerContext,
        access_token: &str,
        path: &str,
    ) -> Result<RequestBuilder, SourceError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(path);
        Ok(self
            .read
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(access_token))
    }
}

/// Принимает изменяемое состояние повторённого опроса, сохраняя исходные вопросы и варианты.
fn poll_receipt_matches(original: &Value, received: &Value) -> bool {
    for key in [
        "multiple_answers",
        "is_anonymous",
        "allow_revote",
        "results_visibility",
    ] {
        if original.get(key) != received.get(key) {
            return false;
        }
    }
    let Some(original_questions) = original.get("questions").and_then(Value::as_array) else {
        return false;
    };
    let Some(received_questions) = received.get("questions").and_then(Value::as_array) else {
        return false;
    };
    original_questions.iter().all(|question| {
        let Some(id) = question.get("uuid") else {
            return false;
        };
        let Some(received_question) = received_questions
            .iter()
            .find(|received| received.get("uuid") == Some(id))
        else {
            return false;
        };
        if question.get("text") != received_question.get("text") {
            return false;
        }
        let Some(original_options) = question.get("options").and_then(Value::as_array) else {
            return false;
        };
        let Some(received_options) = received_question.get("options").and_then(Value::as_array)
        else {
            return false;
        };
        original_options.iter().all(|option| {
            let Some(id) = option.get("uuid") else {
                return false;
            };
            received_options.iter().any(|received| {
                received.get("uuid") == Some(id) && received.get("text") == option.get("text")
            })
        })
    })
}

/// Преобразует отказ в чтении стрима или темы в причину закрытия панели.
fn details_access_error(error: OpenHistoryError) -> DetailsError {
    match error {
        OpenHistoryError::AccessLost => DetailsError::AccessLost,
        OpenHistoryError::Source(error) => DetailsError::Source(error),
        _ => SourceError::InvalidResponse.into(),
    }
}

/// Требует явно указанные проект и пользователя в ответе API владельца.
fn check_explicit_owner(
    owner: &OwnerContext,
    project: Option<&str>,
    user: Option<&str>,
) -> Result<(), SourceError> {
    if project == Some(owner.project_id.as_str()) && user == Some(owner.user_id.as_str()) {
        Ok(())
    } else {
        Err(SourceError::InvalidResponse)
    }
}

/// Проверяет обязательное название в сведениях, сохраняя чтение старых ответов истории.
fn required_title(value: Option<String>) -> Result<String, SourceError> {
    value
        .filter(|name| !name.trim().is_empty())
        .ok_or(SourceError::InvalidResponse)
}

/// Проверяет, что адрес владельца содержит базовый HTTPS-адрес сервера.
pub(super) fn workspace_origin(owner: &OwnerContext) -> Result<Url, SourceError> {
    https_origin(&owner.server).ok_or(SourceError::InvalidResponse)
}

/// Возвращает абсолютную HTTPS-ссылку без учётных данных для системного браузера.
fn registration_target(value: &str) -> Option<String> {
    let value = value.trim();
    let (scheme, address) = value.split_once("://")?;
    let authority = address.split(['/', '?', '#']).next()?;
    // Разбор URL может удалить пустую запись о пользователе и преобразовать обратную косую черту.
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || value.contains(|ch: char| ch.is_control() || ch == '\\')
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    url.host().is_some().then(|| url.into())
}

/// Выполняет запрос, проверяет HTTP-статус и разбирает JSON.
async fn get_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, SourceError> {
    let response = request.send().await.map_err(request_error)?;
    check_status(response.status())?;
    response.json().await.map_err(request_error)
}

/// Переводит статус HTTP в ошибку источника, которую понимает синхронизация.
fn check_status(status: StatusCode) -> Result<(), SourceError> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::GONE => Err(SourceError::CursorPruned),
        StatusCode::UNAUTHORIZED => Err(SourceError::Unauthorized),
        StatusCode::FORBIDDEN => Err(SourceError::Forbidden),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Err(SourceError::Temporary),
        status if status.is_server_error() => Err(SourceError::Temporary),
        _ => Err(SourceError::InvalidResponse),
    }
}

/// Различает неверный запрос или ответ и временный сбой транспорта.
fn request_error(error: reqwest::Error) -> SourceError {
    if error.is_decode() || error.is_builder() {
        SourceError::InvalidResponse
    } else {
        SourceError::Temporary
    }
}

/// Ответ сервера с текущей позицией в журнале.
#[derive(Deserialize)]
struct Epoch {
    epoch_generation: String, // Метка текущего журнала.
    epoch_version: u64,       // Последний номер события в журнале.
}

impl Epoch {
    /// Преобразует ответ сервера в позицию и проверяет допустимый диапазон.
    fn into_cursor(self) -> Result<Cursor, SourceError> {
        let cursor = Cursor {
            epoch_generation: self.epoch_generation,
            epoch_version: self.epoch_version,
        };
        validate_cursor(&cursor)?;
        Ok(cursor)
    }
}

/// Разбирает страницу и проверяет рост позиций. Пропуски между видимыми событиями допустимы.
fn decode_page(
    wire: Vec<Value>,
    owner: &OwnerContext,
    after: &Cursor,
) -> Result<Vec<Event>, SourceError> {
    let mut last_version = after.epoch_version;
    wire.into_iter()
        .map(|value| {
            let (event, _) = wire_event(value, owner, &after.epoch_generation)?;
            let version = event.cursor().epoch_version;
            if version <= last_version {
                return Err(SourceError::InvalidResponse);
            }
            last_version = version;
            Ok(event)
        })
        .collect()
}

/// Внешние поля события в JSON, полученном от сервера.
#[derive(Deserialize)]
struct WireEnvelope {
    schema_version: u64, // Версия формата события. Поддерживается версия 1.
    uuid: String,        // Идентификатор события в журнале.
    epoch_generation: Option<String>, // Метка журнала, если сервер прислал её в самом событии.
    epoch_version: u64,  // Номер события внутри журнала.
    project_id: String,  // Идентификатор проекта, которому принадлежит событие.
    user_uuid: String,   // Идентификатор пользователя, для которого выдано событие.
    object_type: String, // Тип объекта, например сообщение.
    action: String,      // Что произошло с объектом, например создание.
    payload: WirePayload, // Данные события и признак его вида.
}

/// Вложенные данные события из JSON.
#[derive(Deserialize)]
struct WirePayload {
    kind: String,                           // Название события, например `message.created`.
    uuid: Option<String>, // Идентификатор объекта. Для нового сообщения обязателен.
    canonical_message_uuid: Option<String>, // Внутренний UUID, если источник передал его вместе с размещением.
    project_id: Option<String>, // Идентификатор проекта, если сервер повторил его во вложенных данных.
    user_uuid: Option<String>, // Идентификатор пользователя, если сервер повторил его во вложенных данных.
    payload: Option<Value>, // Тело объекта. Для нового сообщения здесь лежат формат и содержимое.
    unread_count: Option<u32>, // Готовый счётчик в событии обновления папки.
    is_archived: Option<bool>, // Признак архива в снимке разговора.
    folder_uuid: Option<Uuid>, // Папка, если событие элемента называет её.
    folder: Option<Uuid>,   // Имя того же поля в системной проекции.
    active_unread_count: Option<u32>, // Активные непрочитанные для канала или темы.
    passive_unread_count: Option<u32>, // Пассивные непрочитанные для канала или темы.
    source_name: Option<String>, // Источник сообщения. Первый срез показывает баннеры Workspace.
    is_own: Option<bool>,   // Признак, что владелец сам отправил сообщение.
    read: Option<bool>,     // Признак, что владелец уже прочитал сообщение.
    starred: Option<bool>,  // Личная отметка владельца, если журнал передал её.
    mentioned: Option<bool>, // Сервер подтвердил прямое упоминание владельца.
    author_uuid: Option<String>, // Идентификатор автора сообщения.
    stream_uuid: Option<String>, // Идентификатор разговора.
    topic_uuid: Option<String>, // Идентификатор темы внутри разговора.
    created_at: Option<String>, // Серверное время создания сообщения.
    updated_at: Option<String>, // Серверное время последней правки.
    poll_state: Option<Value>, // Персональное состояние poll в событии создания или обновления.
}

/// Записи поддерживаемого формата и серверная граница одной страницы.
pub(super) struct HistoryPage {
    pub(super) messages: Vec<HistoryMessage>, // Сообщения поддерживаемого формата.
    pub(super) edge: HistoryEdge,             // Серверный маркер продолжения или конец истории.
}

/// Поля ответа ресурса messages, используемые для записи истории.
#[derive(Deserialize)]
pub(super) struct WireHistoryMessage {
    uuid: Uuid,                             // Публичный идентификатор сообщения.
    canonical_message_uuid: Option<String>, // Первоначальный UUID, который публичный сервер обычно скрывает.
    stream_uuid: Uuid,                      // Разговор сообщения.
    topic_uuid: Uuid,                       // Тема внутри разговора.
    project_id: Option<String>,             // Проект из ответа.
    user_uuid: Option<String>,              // Владелец проекции из ответа.
    author_uuid: Uuid,                      // Автор сообщения.
    created_at: String,                     // Серверное время создания.
    updated_at: Option<String>,             // Серверное время последней правки.
    source_name: Option<String>,            // Серверный носитель сообщения, если он известен.
    pub(super) read: Option<bool>, // Флаг чтения владельца. Старый снимок может его опускать.
    starred: Option<bool>,         // Личная отметка владельца, если сервер передал её.
    payload: WireMessageBody,      // Формат и содержимое сообщения.
    reactions: Option<Value>,      // Число участников по ключу эмодзи.
    reaction_users: Option<Value>, // Полные списки участников небольших групп.
    poll_state: Option<Value>, // Персональные результаты, которые сервер возвращает вместе с опросом.
}

impl WireHistoryMessage {
    /// Принимает подтверждение только для исходного нативного опроса с серверным состоянием.
    fn into_poll_receipt(
        self,
        owner: &OwnerContext,
        snapshot: &super::send::PreparedPoll,
    ) -> Result<HistoryMessage, SendError> {
        let author = Uuid::parse_str(&owner.user_id).map_err(|_| SendError::InvalidInput)?;
        if self.uuid != snapshot.public_id
            || self.stream_uuid != snapshot.stream_id
            || self.topic_uuid != snapshot.topic_id
            || self.author_uuid != author
            || self.source_name.as_deref() != Some("native")
            || !self.poll_state.as_ref().is_some_and(Value::is_object)
            || check_explicit_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
                .is_err()
        {
            return Err(SendError::Unknown);
        }
        let message = self
            .into_history(owner, snapshot.stream_id)
            .map_err(|_| SendError::Unknown)?
            .ok_or(SendError::Unknown)?;
        match &message.body {
            MessageBody::Poll(received) if poll_receipt_matches(&snapshot.payload, received) => {
                Ok(message)
            }
            _ => Err(SendError::Unknown),
        }
    }

    /// Строит исходную строку для превью или цитаты только из подтверждённой проекции.
    pub(super) fn into_presentation(
        self,
        owner: &OwnerContext,
    ) -> Result<Option<HistoryMessage>, SourceError> {
        check_explicit_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())?;
        if self.uuid.is_nil()
            || self.stream_uuid.is_nil()
            || self.topic_uuid.is_nil()
            || self.author_uuid.is_nil()
            || (self.payload.kind == "e2ee" && self.source_name.as_deref() != Some("native"))
        {
            return Err(SourceError::InvalidResponse);
        }
        let stream = self.stream_uuid;
        self.into_history(owner, stream)
    }

    /// Проверяет область ответа и преобразует поддерживаемое сообщение в запись истории.
    fn into_history(
        self,
        owner: &OwnerContext,
        stream: Uuid,
    ) -> Result<Option<HistoryMessage>, SourceError> {
        if self.stream_uuid != stream
            || !matches_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
        {
            return Err(SourceError::InvalidResponse);
        }
        let canonical = if self.payload.is_key_service() {
            check_explicit_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())?;
            if self.source_name.as_deref() != Some("native")
                || self.author_uuid.is_nil()
                || self.stream_uuid.is_nil()
            {
                return Err(SourceError::InvalidResponse);
            }
            key_service_canonical(
                self.canonical_message_uuid.as_deref(),
                self.uuid,
                self.topic_uuid,
            )?
        } else {
            None
        };
        let Some(mut body) = self.payload.into_message_body(canonical)? else {
            return Ok(None);
        };
        if let (MessageBody::Poll(payload), Some(state)) = (&mut body, self.poll_state) {
            if let Some(fields) = payload.as_object_mut() {
                fields.insert("_poll_state".to_owned(), state);
            }
        }
        let created_at =
            HistoryTime::parse(&self.created_at).ok_or(SourceError::InvalidResponse)?;
        let updated_at = self
            .updated_at
            .as_deref()
            .map(|value| HistoryTime::parse(value).ok_or(SourceError::InvalidResponse))
            .transpose()?;
        Ok(Some(HistoryMessage {
            id: self.uuid,
            stream_id: self.stream_uuid,
            topic_id: self.topic_uuid,
            body,
            metadata: HistoryMetadata {
                author_id: Some(self.author_uuid),
                created_at,
                updated_at,
                native_source: self.source_name.as_deref().map(|name| name == "native"),
            },
            reactions: self
                .reactions
                .as_ref()
                .and_then(|counts| {
                    reactions::aggregate(counts, self.reaction_users.as_ref(), owner)
                })
                .unwrap_or_default(),
            read: self.read,
            starred: self.starred,
        }))
    }
}

/// Тело сообщения в ответе сервера.
#[derive(Deserialize)]
struct WireMessageBody {
    kind: String,            // Формат содержимого из ответа.
    content: Option<Value>,  // Текст или зашифрованный конверт для поддерживаемого формата.
    key_uuid: Option<Value>, // Идентификатор поколения ключа у формата `e2ee`.
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>, // Устройство, запрос и остальные поля служебного тела.
}

impl WireMessageBody {
    /// Распознаёт типы, для которых нужны проверенное размещение и отдельная проекция.
    fn is_key_service(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "key_request" | "key_grant" | "key_reject" | "key_announced"
        )
    }

    /// Разбирает общий формат REST и журнала, сохраняя зашифрованный конверт как есть.
    fn into_message_body(
        self,
        canonical_id: Option<Uuid>,
    ) -> Result<Option<MessageBody>, SourceError> {
        if self.is_key_service() {
            let mut fields = self.fields;
            fields.insert("kind".to_owned(), Value::String(self.kind));
            if let Some(key) = self.key_uuid {
                fields.insert("key_uuid".to_owned(), key);
            }
            if let Some(content) = self.content {
                fields.insert("content".to_owned(), content);
            }
            let payload = KeyServicePayload::deserialize(Value::Object(fields))
                .map_err(|_| SourceError::InvalidResponse)?;
            return Ok(Some(MessageBody::KeyService {
                payload,
                canonical_id,
            }));
        }
        if self.kind == "poll" {
            let mut fields = self.fields;
            fields.insert("kind".to_owned(), Value::String(self.kind));
            fields.remove("_poll_state");
            if let Some(content) = self.content {
                fields.insert("content".to_owned(), content);
            }
            return Ok(Some(MessageBody::Poll(Value::Object(fields))));
        }
        match (self.kind.as_str(), self.content) {
            ("markdown", Some(Value::String(text))) => Ok(Some(MessageBody::Markdown(text))),
            ("e2ee", Some(Value::String(ciphertext))) => {
                let key_id = self
                    .key_uuid
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(parse_uuid)
                    .filter(|id| !id.is_nil())
                    .ok_or(SourceError::InvalidResponse)?;
                Ok(Some(MessageBody::Encrypted { key_id, ciphertext }))
            }
            ("markdown" | "e2ee", _) => Err(SourceError::InvalidResponse),
            _ => Ok(None),
        }
    }
}

/// Принимает только точный публичный UUID указанного канонического сообщения в исходной теме.
fn key_service_canonical(
    canonical: Option<&str>,
    public: Uuid,
    topic: Uuid,
) -> Result<Option<Uuid>, SourceError> {
    if public.is_nil() || topic.is_nil() {
        return Err(SourceError::InvalidResponse);
    }
    let Some(canonical) = canonical else {
        return Ok(None);
    };
    let id = Uuid::parse_str(canonical).map_err(|_| SourceError::InvalidResponse)?;
    if id.is_nil() || Uuid::new_v5(&topic, id.to_string().as_bytes()) != public {
        return Err(SourceError::InvalidResponse);
    }
    Ok(Some(id))
}

/// Данные для проверки права на баннер по живому сообщению.
pub(super) struct IncomingMessage {
    pub(super) stream: Uuid, // Идентификатор разговора из события.
    topic: Uuid,             // Идентификатор темы, чьи настройки могут переопределить разговор.
    author: Uuid,            // Идентификатор автора. Для личного разговора это собеседник.
    mentioned: bool,         // Сервер подтвердил прямое упоминание владельца.
}

impl IncomingMessage {
    /// Возвращает данные входящего непрочитанного сообщения из Workspace.
    fn from_wire(payload: &WirePayload, owner: &OwnerContext) -> Option<Self> {
        if payload.source_name.as_deref() != Some("native")
            || payload.is_own != Some(false)
            || payload.read != Some(false)
        {
            return None;
        }
        let author = parse_uuid(payload.author_uuid.as_deref()?)?;
        if parse_uuid(&owner.user_id)? == author {
            return None;
        }
        Some(Self {
            stream: parse_uuid(payload.stream_uuid.as_deref()?)?,
            topic: parse_uuid(payload.topic_uuid.as_deref()?)?,
            author,
            mentioned: payload.mentioned == Some(true),
        })
    }
}

impl WirePayload {
    /// Извлекает поля для упорядоченной истории. Старые снимки могут не содержать даты.
    fn history_metadata(&self) -> Option<HistoryMetadata> {
        Some(HistoryMetadata {
            author_id: self.author_uuid.as_deref().and_then(parse_uuid),
            created_at: HistoryTime::parse(self.created_at.as_deref()?)?,
            updated_at: self.updated_at.as_deref().and_then(HistoryTime::parse),
            native_source: self.source_name.as_deref().map(|name| name == "native"),
        })
    }

    /// Возвращает адрес, если снимок содержит стрим и тему.
    fn placement(&self) -> Option<MessagePlacement> {
        Some(MessagePlacement {
            stream_id: parse_uuid(self.stream_uuid.as_deref()?)?.to_string(),
            topic_id: parse_uuid(self.topic_uuid.as_deref()?)?.to_string(),
        })
    }

    /// Возвращает точный адрес чтения, если сервер передал его в событии сообщения.
    fn read_scope(&self) -> Option<HistoryScope> {
        let stream_id = self.stream_uuid.as_deref().and_then(parse_uuid)?;
        let topic_id = self.topic_uuid.as_deref().and_then(parse_uuid)?;
        (!stream_id.is_nil() && !topic_id.is_nil()).then_some(HistoryScope {
            stream_id,
            topic_id: Some(topic_id),
        })
    }
}

/// Счётчик и идентификаторы папки в ответе REST.
#[derive(Deserialize)]
struct WireFolder {
    uuid: String,               // Идентификатор системной папки для проверки.
    project_id: Option<String>, // Проект. Публичный запрос может не возвращать это поле.
    user_uuid: Option<String>,  // Пользователь. Публичный запрос может не возвращать это поле.
    unread_count: u32,          // Готовое число непрочитанных.
}

impl WireFolder {
    /// Проверяет папку и возвращает её счётчик.
    fn into_count(self, owner: &OwnerContext) -> Result<u32, SourceError> {
        if self.uuid != ALL_CHATS_FOLDER_ID
            || !matches_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
        {
            return Err(SourceError::InvalidResponse);
        }
        Ok(self.unread_count)
    }
}

/// Сведения о разговоре, которые нужны для проверки системного уведомления.
#[derive(Deserialize)]
struct WireStream {
    name: Option<String>,        // Название, которое нужно только панели сведений.
    description: Option<String>, // Описание канала, если оно заполнено.
    color: Option<u32>,          // Цвет значка стрима.
    owner: Option<String>,       // UUID владельца стрима.
    invite_only: Option<bool>,   // Доступ по приглашению.
    uuid: String,                // Идентификатор запрошенного разговора.
    project_id: Option<String>,  // Проект, если он есть в ответе.
    user_uuid: Option<String>,   // Пользователь, если он есть в ответе.
    source_name: Option<String>, // Нативный стрим или внешний провайдер, если сервер указал.
    private: bool,               // Признак личного разговора.
    is_archived: bool,           // Признак архивного разговора.
    direct_user_uuid: Option<String>, // Идентификатор собеседника для личного разговора.
    default_topic_uuid: Option<Value>, // Тема отправки, её формат проверяем отдельно от чтения.
    encryption: Option<Value>,   // Только JSON false разрешает подготовить открытый текст.
    current_encryption_key_uuid: Option<Value>, // Текущее поколение из снимка стрима.
    allow_key_sharing_by_holders: Option<bool>, // `None` у сервера со старой политикой выдачи ключей.
    notification_mode: StreamNotificationMode,  // Настройка уведомлений разговора.
}

impl WireStream {
    /// Различает нативный и явно внешний Markdown для указанного владельца.
    fn markdown_origin(&self, owner: &OwnerContext) -> MarkdownOrigin {
        if check_explicit_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
            .is_err()
        {
            return MarkdownOrigin::Unknown;
        }
        match self.source_name.as_deref() {
            Some("native") => MarkdownOrigin::Native,
            Some(source) if !source.trim().is_empty() => MarkdownOrigin::External,
            _ => MarkdownOrigin::Unknown,
        }
    }

    /// Определяет личку по признаку приватности и подтверждённому UUID собеседника.
    fn is_direct(&self) -> bool {
        self.private
            && self
                .direct_user_uuid
                .as_deref()
                .and_then(parse_uuid)
                .is_some()
    }

    /// Разрешает открытый текст только в рабочем стриме с явным отключением шифрования.
    fn check_plain_send(&self) -> Result<(), DirectSendError> {
        if self.is_archived {
            return Err(DirectSendError::AccessLost);
        }
        if !matches!(self.encryption, Some(Value::Bool(false))) {
            return Err(DirectSendError::EncryptionUnavailable);
        }
        Ok(())
    }

    /// Проверяет идентификатор разговора и владельца данных.
    fn matches(&self, owner: &OwnerContext, incoming: &IncomingMessage) -> bool {
        parse_uuid(&self.uuid) == Some(incoming.stream)
            && matches_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
    }
}

/// Сведения о теме, чья настройка может переопределить уведомления разговора.
#[derive(Deserialize)]
struct WireTopic {
    name: Option<String>,       // Название, которое нужно только панели сведений.
    uuid: String,               // Идентификатор запрошенной темы.
    stream_uuid: String,        // Идентификатор разговора, которому принадлежит тема.
    project_id: Option<String>, // Проект, если он есть в ответе.
    user_uuid: Option<String>,  // Пользователь, если он есть в ответе.
    is_done: Option<bool>,      // Закрытие темы, неизвестно у старых ответов.
    notification_mode: TopicNotificationMode, // Настройка уведомлений темы.
    unread_count: Option<u32>,  // Общий счётчик, может отсутствовать в старом ответе.
    active_unread_count: Option<u32>, // Счётчик сообщений с уведомлениями.
    passive_unread_count: Option<u32>, // Счётчик остальных непрочитанных.
    summary: Option<String>,    // Текст последней серверной сводки.
    summary_enabled: Option<bool>, // Отсутствие поля означает, что сводка включена.
    summary_has_new_messages: Option<bool>, // Признак новых сообщений после сводки.
}

impl WireTopic {
    /// Проверяет идентификаторы темы, разговора и владельца данных.
    fn matches(&self, owner: &OwnerContext, stream: Uuid, topic: Uuid) -> bool {
        parse_uuid(&self.uuid) == Some(topic)
            && parse_uuid(&self.stream_uuid) == Some(stream)
            && matches_owner(owner, self.project_id.as_deref(), self.user_uuid.as_deref())
    }
}

/// Применяет настройки владельца к личке или точной теме канала.
fn notification_scope_for(
    stream: &WireStream,
    topic: &WireTopic,
    incoming: &IncomingMessage,
    markdown: &str,
) -> Option<HistoryScope> {
    let allowed = match topic.notification_mode {
        TopicNotificationMode::Mute => false,
        TopicNotificationMode::Default => stream.notification_mode != StreamNotificationMode::Muted,
        TopicNotificationMode::Unmute | TopicNotificationMode::Follow => true,
    };
    (allowed
        && (stream.private
            || topic.notification_mode == TopicNotificationMode::Follow
            || stream.notification_mode == StreamNotificationMode::AllMessages
            || incoming.mentioned
            || has_wildcard_mention(markdown)))
    .then_some(HistoryScope {
        stream_id: incoming.stream,
        topic_id: (!stream.private).then_some(incoming.topic),
    })
}

/// Ищет массовую отметку по границам слова, как в политике Electron.
fn has_wildcard_mention(markdown: &str) -> bool {
    markdown.match_indices('@').any(|(index, _)| {
        let prefix = markdown[..index].chars().next_back();
        if !prefix.is_none_or(|ch| ch.is_whitespace() || "([{\"'.,!?;:".contains(ch)) {
            return false;
        }
        let suffix = &markdown[index + 1..];
        ["all", "everyone", "channel"].into_iter().any(|word| {
            suffix
                .get(..word.len())
                .is_some_and(|part| part.eq_ignore_ascii_case(word))
                && !suffix[word.len()..]
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        })
    })
}

/// Проверяет поля владельца, когда сервер повторяет их в полезной нагрузке.
fn matches_owner(owner: &OwnerContext, project: Option<&str>, user: Option<&str>) -> bool {
    project.is_none_or(|id| id == owner.project_id) && user.is_none_or(|id| id == owner.user_id)
}

/// Разбирает изменения папок и видимости разговоров из журнала Messenger.
fn folder_event(
    wire: &WireEnvelope,
    owner: &OwnerContext,
    cursor: &Cursor,
) -> Result<Option<Event>, SourceError> {
    let resource = wire.object_type.as_str();
    let action = wire.action.as_str();
    let payload = &wire.payload;
    let archived = payload
        .is_archived
        .or((action == "created").then_some(false));
    if !matches!(
        (resource, action),
        ("folder" | "folder_item", "created" | "updated" | "deleted")
    ) && !(resource == "stream" && matches!(action, "created" | "updated") && archived.is_some())
    {
        return Ok(None);
    }
    if payload.kind.split_once('.') != Some((resource, action))
        || !matches_owner(
            owner,
            payload.project_id.as_deref(),
            payload.user_uuid.as_deref(),
        )
    {
        return Err(SourceError::InvalidResponse);
    }
    let id = payload
        .uuid
        .as_deref()
        .and_then(parse_uuid)
        .ok_or(SourceError::InvalidResponse)?;
    let change = match (resource, action) {
        ("folder", "deleted") => FolderChange::DeleteFolder(id),
        ("folder", _) if id.is_nil() => {
            let count = payload.unread_count.ok_or(SourceError::InvalidResponse)?;
            return Ok(Some(Event::UnreadChanged {
                cursor: cursor.clone(),
                count,
            }));
        }
        ("folder", _) => FolderChange::Refresh(Some(id)),
        ("folder_item", "deleted") => FolderChange::DeleteItem(id),
        ("folder_item", _) => FolderChange::Refresh(payload.folder_uuid.or(payload.folder)),
        ("stream", _) => FolderChange::StreamChanged {
            stream_id: id,
            archived: archived.expect("проверено наличие признака архива"),
        },
        _ => unreachable!(),
    };
    Ok(Some(Event::FolderChanged {
        cursor: cursor.clone(),
        change,
        sidebar: None,
    }))
}

/// Разбирает серверный UUID для сравнения идентификаторов и построения URL.
fn parse_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value).ok()
}

/// Формирует DTO зашифрованного тела для создания и правки.
pub(super) fn encrypted_payload(key_id: Uuid, ciphertext: &str) -> Value {
    serde_json::json!({ "kind": "e2ee", "key_uuid": key_id, "content": ciphertext })
}

/// Различает подтверждённую ссылку, отсутствие фото и необходимость сверки профиля.
fn wire_avatar_update(value: Option<&Value>) -> AvatarUpdate {
    match value {
        Some(Value::Null) => AvatarUpdate::Reference(None),
        Some(Value::String(reference)) => normalize_avatar_reference(reference)
            .map_or(AvatarUpdate::Reconcile, |reference| {
                AvatarUpdate::Reference(Some(reference))
            }),
        _ => AvatarUpdate::Reconcile,
    }
}

/// Проверяет контекст и преобразует событие журнала в изменение для Sync.
pub(super) fn wire_event(
    value: Value,
    owner: &OwnerContext,
    epoch: &str,
) -> Result<(Event, Option<IncomingMessage>), SourceError> {
    let wire: WireEnvelope =
        WireEnvelope::deserialize(&value).map_err(|_| SourceError::InvalidResponse)?;
    let cursor = Cursor {
        epoch_generation: epoch.to_owned(),
        epoch_version: wire.epoch_version,
    };
    validate_cursor(&cursor)?;
    if cursor.epoch_version == 0
        || wire.schema_version != 1
        || !nonempty(&wire.uuid)
        || !nonempty(&wire.object_type)
        || !nonempty(&wire.action)
        || !nonempty(&wire.payload.kind)
        || wire.project_id != owner.project_id
        || wire.user_uuid != owner.user_id
    {
        return Err(SourceError::InvalidResponse);
    }
    if wire
        .epoch_generation
        .as_deref()
        .is_some_and(|value| value != epoch)
    {
        return Err(SourceError::CursorPruned);
    }

    if let Some(change) =
        mail::decode_change(owner, &wire.object_type, &wire.action, &value["payload"])
            .map_err(|_| SourceError::InvalidResponse)?
    {
        // Снимки подключений используют один формат для всех провайдеров. Проверяем его
        // до выбора получателя и перечитываем только данные затронутого раздела.
        let provider = value["payload"]["snapshot"].get("provider");
        let event = match (wire.object_type.as_str(), provider) {
            ("external_account", Some(provider)) if provider.as_str() == Some("zulip") => {
                Event::ExternalAccountsChanged(cursor)
            }
            ("external_account", Some(provider)) if provider.as_str() != Some("imap_smtp") => {
                Event::Checkpoint(cursor)
            }
            _ => Event::MailChanged { cursor, change },
        };
        return Ok((event, None));
    }

    let message_created = wire.object_type == "message" && wire.action == "created";
    if message_created != (wire.payload.kind == "message.created") {
        return Err(SourceError::InvalidResponse);
    }
    if wire.object_type == "message"
        && wire.action == "read"
        && matches!(wire.payload.kind.as_str(), "message.read" | "messages.read")
    {
        if !matches_owner(
            owner,
            wire.payload.project_id.as_deref(),
            wire.payload.user_uuid.as_deref(),
        ) {
            return Err(SourceError::InvalidResponse);
        }
        let payload = &wire.payload;
        let scope = payload.read_scope();
        let (flags, revalidate) = if payload.kind == "message.read" {
            let id = payload
                .uuid
                .as_deref()
                .and_then(parse_uuid)
                .filter(|id| !id.is_nil());
            // Одинаковый формат у одиночной отметки и ответа на чтение до границы.
            let revalidate = id.is_none() || payload.read.is_none() || payload.read == Some(true);
            (id.zip(payload.read).into_iter().collect(), revalidate)
        } else {
            match value["payload"]["message_uuids"].as_array() {
                Some(ids) => {
                    let parsed = ids
                        .iter()
                        .map(|id| {
                            id.as_str()
                                .and_then(parse_uuid)
                                .filter(|id| !id.is_nil())
                                .map(|id| (id, true))
                        })
                        .collect::<Option<Vec<_>>>();
                    match parsed {
                        Some(parsed) => (parsed, false),
                        None => (Vec::new(), true),
                    }
                }
                None => (Vec::new(), true),
            }
        };
        return Ok((
            Event::HistoryRead {
                cursor,
                flags,
                scope,
                revalidate,
            },
            None,
        ));
    }
    if wire.object_type == "message_reaction" {
        return Ok((
            reactions::own_reaction_event(&value["payload"], owner, cursor, &wire.action)?,
            None,
        ));
    }
    if wire.object_type == "file"
        && matches!(
            (wire.action.as_str(), wire.payload.kind.as_str()),
            ("deleted", "file.deleted") | ("updated", "file.updated")
        )
    {
        let deleted = wire.action == "deleted";
        // У file.updated поле user_uuid внутри payload — загрузивший файл. Получатель уже сверен
        // по конверту, а file.deleted не передаёт в payload автора файла.
        if !matches_owner(
            owner,
            wire.payload.project_id.as_deref(),
            wire.payload.user_uuid.as_deref().filter(|_| deleted),
        ) {
            return Err(SourceError::InvalidResponse);
        }
        let file_id = wire
            .payload
            .uuid
            .as_deref()
            .and_then(parse_uuid)
            .filter(|id| !id.is_nil());
        let event = match file_id {
            Some(file_id) if deleted => Event::FileDeleted { cursor, file_id },
            Some(file_id) => Event::FileUpdated { cursor, file_id },
            None => Event::Checkpoint(cursor),
        };
        return Ok((event, None));
    }
    if wire.object_type == "user" && wire.action == "updated" && wire.payload.kind == "user.updated"
    {
        if !matches_owner(
            owner,
            wire.payload.project_id.as_deref(),
            wire.payload.user_uuid.as_deref(),
        ) {
            return Err(SourceError::InvalidResponse);
        }
        let Some(user_id) = wire
            .payload
            .uuid
            .as_deref()
            .and_then(parse_uuid)
            .filter(|id| !id.is_nil())
        else {
            // Без UUID нельзя определить чей профиль сверять. Позиция журнала всё равно пригодна.
            return Ok((Event::Checkpoint(cursor), None));
        };
        let payload = &value["payload"];
        // Старое событие может содержать UUID и аватар без обязательных полей карточки.
        return Ok((
            Event::UserUpdated {
                cursor,
                user_id,
                avatar: wire_avatar_update(payload.get("avatar")),
                sidebar: sidebar::wire_sidebar_change(&wire, payload, owner).map(Box::new),
            },
            None,
        ));
    }
    // Стрим и тема могут одним снимком обновить каталог, счётчики и правый сайдбар.
    let sidebar_change = sidebar::wire_sidebar_change(&wire, &value["payload"], owner);
    let mut folder_event = folder_event(&wire, owner, &cursor)?;
    if wire.action == "created" && matches!(&sidebar_change, Some(SidebarChange::Topic { .. })) {
        folder_event = Some(Event::FolderChanged {
            cursor: cursor.clone(),
            change: FolderChange::TopicCreated,
            sidebar: None,
        });
    }
    if let Some(Event::FolderChanged { sidebar, .. }) = &mut folder_event {
        *sidebar = sidebar_change.clone().map(Box::new);
    }
    let fallback_event = || {
        folder_event
            .clone()
            .unwrap_or_else(|| match &sidebar_change {
                Some(change) => Event::SidebarChanged {
                    cursor: cursor.clone(),
                    change: change.clone(),
                },
                None => Event::Checkpoint(cursor.clone()),
            })
    };
    let folder = match &folder_event {
        Some(Event::FolderChanged {
            change:
                change @ (FolderChange::StreamChanged {
                    archived: false, ..
                }
                | FolderChange::TopicCreated),
            ..
        }) => Some(*change),
        Some(event) => return Ok((event.clone(), None)),
        None => None,
    };
    if matches!(wire.object_type.as_str(), "stream" | "topic")
        && matches!(wire.action.as_str(), "created" | "updated" | "read")
    {
        let payload = &wire.payload;
        let Some(id) = payload
            .uuid
            .as_deref()
            .and_then(parse_uuid)
            .filter(|id| !id.is_nil())
        else {
            return Ok((fallback_event(), None));
        };
        let (stream_id, topic_id) = if wire.object_type == "topic" {
            let Some(stream_id) = payload
                .stream_uuid
                .as_deref()
                .and_then(parse_uuid)
                .filter(|id| !id.is_nil())
            else {
                return Ok((fallback_event(), None));
            };
            (stream_id, Some(id))
        } else {
            (id, None)
        };
        let read_event = wire.action == "read";
        let counts = payload.unread_count.zip(
            payload
                .active_unread_count
                .zip(payload.passive_unread_count),
        );
        if !read_event && counts.is_none() {
            return Ok((fallback_event(), None));
        }
        if payload.kind.split_once('.') != Some((wire.object_type.as_str(), wire.action.as_str()))
            || !matches_owner(
                owner,
                payload.project_id.as_deref(),
                payload.user_uuid.as_deref(),
            )
        {
            return Err(SourceError::InvalidResponse);
        }
        let Some((total, (active, passive))) = counts else {
            return Ok((
                Event::HistoryRead {
                    cursor,
                    flags: Vec::new(),
                    scope: Some(HistoryScope {
                        stream_id,
                        topic_id,
                    }),
                    revalidate: true,
                },
                None,
            ));
        };
        return Ok((
            Event::CatalogCountsChanged {
                cursor,
                counts: CatalogCounts {
                    stream_id,
                    topic_id,
                    total,
                    active,
                    passive,
                },
                folder,
                sidebar: sidebar_change.map(Box::new),
                revalidate_read: read_event,
            },
            None,
        ));
    }
    let message_updated = wire.object_type == "message" && wire.action == "updated";
    let history = match (wire.object_type.as_str(), wire.action.as_str()) {
        ("message" | "topic" | "stream", "deleted") => {
            let payload = &wire.payload;
            if payload.kind.strip_suffix(".deleted") != Some(wire.object_type.as_str())
                || !matches_owner(
                    owner,
                    payload.project_id.as_deref(),
                    payload.user_uuid.as_deref(),
                )
            {
                return Err(SourceError::InvalidResponse);
            }
            // Отзыв стрима приходит только удалённому участнику. Событие stream_binding.deleted получают остальные.
            let id = parse_uuid(
                payload
                    .uuid
                    .as_deref()
                    .ok_or(SourceError::InvalidResponse)?,
            )
            .ok_or(SourceError::InvalidResponse)?
            .to_string();
            Some(match wire.object_type.as_str() {
                "stream" => HistoryChange::RemoveStream(id),
                "topic" => HistoryChange::RemoveTopic(MessagePlacement {
                    stream_id: payload
                        .stream_uuid
                        .as_deref()
                        .and_then(parse_uuid)
                        .ok_or(SourceError::InvalidResponse)?
                        .to_string(),
                    topic_id: id,
                }),
                _ => HistoryChange::RemoveMessage(id),
            })
        }
        _ => None,
    };
    if let Some(change) = history {
        return Ok((Event::HistoryChanged { cursor, change }, None));
    }
    if !message_created && !message_updated {
        return Ok((fallback_event(), None));
    }
    if message_updated && wire.payload.kind != "message.updated" {
        return Err(SourceError::InvalidResponse);
    }

    let payload = wire.payload;
    let placement = payload.placement();
    let metadata = payload.history_metadata();
    let incoming = IncomingMessage::from_wire(&payload, owner);
    let id = payload
        .uuid
        .filter(|id| nonempty(id))
        .ok_or(SourceError::InvalidResponse)?;
    let id = parse_uuid(&id).map_or(id, |uuid| uuid.to_string());
    if !matches_owner(
        owner,
        payload.project_id.as_deref(),
        payload.user_uuid.as_deref(),
    ) {
        return Err(SourceError::InvalidResponse);
    }
    let body: WireMessageBody =
        serde_json::from_value(payload.payload.ok_or(SourceError::InvalidResponse)?)
            .map_err(|_| SourceError::InvalidResponse)?;
    if !nonempty(&body.kind) {
        return Err(SourceError::InvalidResponse);
    }
    let canonical = if body.is_key_service() {
        if payload.source_name.as_deref() != Some("native")
            || metadata
                .as_ref()
                .and_then(|value| value.author_id)
                .is_none_or(|id| id.is_nil())
        {
            return Err(SourceError::InvalidResponse);
        }
        let placement = placement.as_ref().ok_or(SourceError::InvalidResponse)?;
        if parse_uuid(&placement.stream_id).is_none_or(|id| id.is_nil()) {
            return Err(SourceError::InvalidResponse);
        }
        key_service_canonical(
            payload.canonical_message_uuid.as_deref(),
            parse_uuid(&id).ok_or(SourceError::InvalidResponse)?,
            parse_uuid(&placement.topic_id).ok_or(SourceError::InvalidResponse)?,
        )?
    } else {
        None
    };
    let Some(mut body) = body.into_message_body(canonical)? else {
        if message_updated {
            return Ok((
                Event::HistoryChanged {
                    cursor,
                    change: HistoryChange::RemoveMessage(id),
                },
                None,
            ));
        }
        return Ok((Event::Checkpoint(cursor), None));
    };
    if let (MessageBody::Poll(poll), Some(state)) = (&mut body, payload.poll_state) {
        if let Some(fields) = poll.as_object_mut() {
            fields.insert("_poll_state".to_owned(), state);
        }
    }
    // Уведомления для защищённых тел подключаются вместе с поддержкой защищённых чатов.
    let incoming = incoming.filter(|_| body.markdown().is_some());
    let message = Message { id, body };
    if message_updated {
        return Ok((
            Event::HistoryChanged {
                cursor,
                change: HistoryChange::Edit {
                    message,
                    placement,
                    starred: payload.starred,
                    reactions: value["payload"].get("reactions").and_then(|counts| {
                        reactions::aggregate(counts, value["payload"].get("reaction_users"), owner)
                    }),
                },
            },
            None,
        ));
    }
    Ok((
        Event::MessageCreated {
            cursor,
            message,
            placement,
            metadata,
            read: payload.read,
        },
        incoming,
    ))
}

/// Проверяет метку журнала и то, что номер позиции помещается в SQLite.
pub(super) fn validate_cursor(cursor: &Cursor) -> Result<(), SourceError> {
    if !nonempty(&cursor.epoch_generation) || i64::try_from(cursor.epoch_version).is_err() {
        return Err(SourceError::InvalidResponse);
    }
    Ok(())
}

/// Проверяет, что строка непустая и без пробелов по краям.
fn nonempty(value: &str) -> bool {
    !value.is_empty() && value == value.trim()
}

#[cfg(test)]
#[path = "rest/page_limits.rs"]
mod page_limits;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Даже при совпадении UUID и тела нужна нативная квитанция с состоянием опроса.
    #[test]
    fn poll_receipt_rejects_missing_state_or_wrong_source() {
        let author = Uuid::from_u128(4);
        let mut owner = owner();
        owner.user_id = author.to_string();
        let snapshot = super::super::send::PreparedPoll::simple(
            owner.clone(),
            SessionGeneration(1),
            Uuid::from_u128(3),
            Uuid::from_u128(2),
            "Когда?",
            &["Утром", "Вечером"],
        )
        .unwrap();
        let good = json!({
            "uuid": snapshot.public_id, "stream_uuid": snapshot.stream_id,
            "topic_uuid": snapshot.topic_id, "project_id": owner.project_id,
            "user_uuid": author, "author_uuid": author, "source_name": "native",
            "created_at": "2026-01-01T12:00:00Z", "payload": snapshot.payload,
            "poll_state": {"is_closed": false, "questions": []}
        });
        let parse = |value| {
            serde_json::from_value::<WireHistoryMessage>(value)
                .unwrap()
                .into_poll_receipt(&owner, &snapshot)
        };
        assert_eq!(parse(good.clone()).unwrap().id, snapshot.public_id);
        for (field, invalid) in [
            ("source_name", json!("zulip")),
            ("source_name", Value::Null),
            ("poll_state", Value::Null),
            ("poll_state", json!([])),
        ] {
            let mut bad = good.clone();
            bad[field] = invalid;
            assert_eq!(parse(bad), Err(SendError::Unknown));
        }
    }

    #[test]
    fn poll_receipt_allows_server_state_changes_but_keeps_original_options() {
        let original = json!({
            "questions": [{"uuid":"q1", "text":"When?", "options":[
                {"uuid":"a1", "text":"Morning"}, {"uuid":"a2", "text":"Evening"}
            ]}],
            "multiple_answers": false, "is_anonymous": true,
            "allow_revote": false, "results_visibility":"always"
        });
        let current = json!({
            "questions": [{"uuid":"q1", "text":"When?", "options":[
                {"uuid":"a1", "text":"Morning"}, {"uuid":"a2", "text":"Evening"},
                {"uuid":"a3", "text":"Later"}
            ]}],
            "multiple_answers": false, "is_anonymous": true,
            "allow_revote": false, "results_visibility":"always",
            "allow_adding_options": true, "closed_at": null
        });
        assert!(poll_receipt_matches(&original, &current));
        let changed = json!({"questions":[{"uuid":"q1","text":"When?","options":[
            {"uuid":"a1","text":"Morning changed"},{"uuid":"a2","text":"Evening"}
        ]}],"multiple_answers":false,"is_anonymous":true,"allow_revote":false,"results_visibility":"always"});
        assert!(!poll_receipt_matches(&original, &changed));
    }

    #[test]
    fn poll_wire_payload_is_preserved_as_a_distinct_message_body() {
        let payload = serde_json::json!({
            "kind": "poll",
            "questions": [{
                "uuid": "1a7d6a86-21e4-4a2d-b257-7dfb3b0d7dc0",
                "text": "Время?",
                "options": [
                    {"uuid": "c2fb4ccd-3f3f-4e31-b9f0-56a47d4681b0", "text": "Утром"},
                    {"uuid": "8b6591b5-b89f-47dc-9ec8-f2ea97db3452", "text": "Вечером"}
                ]
            }],
            "multiple_answers": false,
            "is_anonymous": true,
            "allow_revote": false,
            "results_visibility": "always"
        });
        let wire: WireMessageBody = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(
            wire.into_message_body(None).unwrap(),
            Some(MessageBody::Poll(payload))
        );
    }
    use crate::context::AccountId;

    /// Создаёт владельца данных для тестов журнала.
    fn owner() -> OwnerContext {
        OwnerContext {
            account_id: AccountId("local-account".into()),
            server: "https://example.test".into(),
            organization_id: "organization".into(),
            project_id: "project".into(),
            user_id: "recipient".into(),
        }
    }

    /// Проверяет настройки тем, серверное упоминание и границы массовой отметки.
    #[test]
    fn notification_policy_returns_true_conversation_scope() {
        let stream_id = Uuid::from_u128(101);
        let topic_id = Uuid::from_u128(102);
        let mut stream: WireStream = serde_json::from_value(json!({
            "uuid": stream_id, "private": false, "is_archived": false,
            "notification_mode": "mentions_only"
        }))
        .unwrap();
        let mut topic: WireTopic = serde_json::from_value(json!({
            "uuid": topic_id, "stream_uuid": stream_id, "notification_mode": "default"
        }))
        .unwrap();
        let mut incoming = IncomingMessage {
            stream: stream_id,
            topic: topic_id,
            author: Uuid::from_u128(103),
            mentioned: false,
        };
        let channel = Some(HistoryScope {
            stream_id,
            topic_id: Some(topic_id),
        });
        let dm = Some(HistoryScope {
            stream_id,
            topic_id: None,
        });
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            None
        );
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "(@ALL)"),
            channel
        );
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "x@all @everyone_else"),
            None
        );
        incoming.mentioned = true;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            channel
        );
        stream.notification_mode = StreamNotificationMode::Muted;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            None
        );
        incoming.mentioned = false;
        topic.notification_mode = TopicNotificationMode::Follow;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            channel
        );
        stream.notification_mode = StreamNotificationMode::AllMessages;
        topic.notification_mode = TopicNotificationMode::Default;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            channel
        );
        topic.notification_mode = TopicNotificationMode::Mute;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "(@all)"),
            None
        );
        stream.private = true;
        stream.notification_mode = StreamNotificationMode::MentionsOnly;
        topic.notification_mode = TopicNotificationMode::Default;
        assert_eq!(
            notification_scope_for(&stream, &topic, &incoming, "text"),
            dm
        );
    }

    /// Создаёт позицию тестового журнала с заданным номером.
    fn cursor(version: u64) -> Cursor {
        Cursor {
            epoch_generation: "epoch".to_owned(),
            epoch_version: version,
        }
    }

    /// Удаление привязки для оставшегося участника не означает отзыв канала.
    #[test]
    fn legacy_stream_binding_deletion_identifies_binding_without_revoking_history() {
        let event = json!({
            "schema_version": 1, "uuid": "event", "epoch_version": 1,
            "project_id": "project", "user_uuid": "recipient",
            "object_type": "stream_binding", "action": "deleted",
            "payload": { "kind": "stream_binding.deleted", "project_id": "project", "user_uuid": "recipient", "uuid": "00000000-0000-0000-0000-000000000004" }
        });
        assert!(matches!(
            wire_event(event, &owner(), "epoch").unwrap().0,
            Event::SidebarChanged { change: crate::messenger::details::SidebarChange::MembershipBinding(id), .. }
                if id == Uuid::from_u128(4)
        ));
    }

    /// Создаёт событие для получателя, отличного от пользователя в снимке.
    fn user_updated(version: u64, fields: Value) -> Value {
        let mut payload = json!({
            "kind": "user.updated",
            "uuid": Uuid::from_u128(4),
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        json!({
            "schema_version": 1, "uuid": "event", "epoch_version": version,
            "project_id": "project", "user_uuid": "recipient",
            "object_type": "user", "action": "updated", "payload": payload,
        })
    }

    /// Снимок сохраняет карточку, а старые события обновляют аватар даже без имени пользователя.
    #[test]
    fn user_events_decode_avatar_independently_from_sidebar_profile() {
        let file = format!("urn:image:{}", Uuid::from_u128(0xabc));
        let wire_file = format!(
            "urn:image:{}",
            Uuid::from_u128(0xabc).to_string().to_uppercase()
        );
        let fallback = "urn:gravatar:abcdabcdabcdabcdabcdabcdabcdabcd";
        let events = decode_page(
            vec![
                user_updated(1, json!({"username": "avatar-owner", "avatar": wire_file})),
                user_updated(2, json!({"avatar": fallback})),
                user_updated(3, json!({"avatar": null})),
                user_updated(4, json!({})),
                user_updated(5, json!({"avatar": "urn:image:wrong"})),
            ],
            &owner(),
            &cursor(0),
        )
        .unwrap();
        let [
            Event::UserUpdated {
                user_id,
                avatar: AvatarUpdate::Reference(Some(reference)),
                sidebar: Some(sidebar),
                ..
            },
            Event::UserUpdated {
                avatar: AvatarUpdate::Reference(Some(external)),
                sidebar: None,
                ..
            },
            Event::UserUpdated {
                avatar: AvatarUpdate::Reference(None),
                ..
            },
            Event::UserUpdated {
                avatar: AvatarUpdate::Reconcile,
                ..
            },
            Event::UserUpdated {
                avatar: AvatarUpdate::Reconcile,
                ..
            },
        ] = events.as_slice()
        else {
            panic!("неожиданное преобразование событий профиля: {events:?}");
        };
        assert_eq!(*user_id, Uuid::from_u128(4));
        assert_eq!(reference, &file);
        assert_eq!(external, fallback);
        assert!(matches!(
            sidebar.as_ref(),
            crate::messenger::details::SidebarChange::Profile { user_id: target, profile }
                if target == user_id && profile.display_name == "avatar-owner"
        ));
    }

    /// Отклоняет событие, которое во вложенных полях указывает чужой контекст.
    #[test]
    fn refuses_user_events_from_a_different_context() {
        for fields in [
            json!({"project_id": "other"}),
            json!({"user_uuid": "other"}),
        ] {
            assert_eq!(
                wire_event(user_updated(1, fields), &owner(), "epoch").map(|(event, _)| event),
                Err(SourceError::InvalidResponse)
            );
        }
    }

    /// Неполное событие без пользователя оставляет позицию журнала доступной для продолжения.
    #[test]
    fn user_events_without_a_subject_advance_as_checkpoints() {
        let event = user_updated(1, json!({"uuid": null}));
        assert_eq!(
            wire_event(event, &owner(), "epoch").unwrap().0,
            Event::Checkpoint(cursor(1))
        );
    }

    /// Передаёт удаление файла в кэш, даже когда событие не содержит стрим и профиль.
    #[test]
    fn file_deletion_identifies_avatar_file_in_the_recipient_context() {
        let file_id = Uuid::from_u128(7);
        let event = json!({
            "schema_version": 1, "uuid": "event", "epoch_version": 1,
            "project_id": "project", "user_uuid": "recipient",
            "object_type": "file", "action": "deleted",
            "payload": { "kind": "file.deleted", "uuid": file_id, "stream_uuid": null },
        });
        assert_eq!(
            decode_page(vec![event.clone()], &owner(), &cursor(0)).unwrap(),
            [Event::FileDeleted {
                cursor: cursor(1),
                file_id
            }],
        );
        let mut foreign = event;
        foreign["payload"]["project_id"] = json!("other");
        assert_eq!(
            wire_event(foreign, &owner(), "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
    }

    /// В file.updated автор файла может отличаться от получателя, а проект должен совпадать.
    #[test]
    fn file_update_distinguishes_uploader_from_recipient() {
        let file_id = Uuid::from_u128(8);
        let mut event = json!({
            "schema_version": 1, "uuid": "event", "epoch_version": 1,
            "project_id": "project", "user_uuid": "recipient",
            "object_type": "file", "action": "updated",
            "payload": {"kind": "file.updated", "uuid": file_id,
                        "user_uuid": Uuid::from_u128(9), "project_id": "project"},
        });
        assert_eq!(
            decode_page(vec![event.clone()], &owner(), &cursor(0)).unwrap(),
            [Event::FileUpdated {
                cursor: cursor(1),
                file_id
            }],
        );
        event["payload"]["project_id"] = json!("other");
        assert_eq!(
            wire_event(event, &owner(), "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse),
        );
    }

    /// Создаёт JSON события о новом сообщении для теста.
    fn message(version: u64) -> Value {
        json!({
            "schema_version": 1,
            "uuid": "event-uuid",
            "epoch_version": version,
            "project_id": "project",
            "user_uuid": "recipient",
            "object_type": "message",
            "action": "created",
            "payload": {
                "kind": "message.created",
                "uuid": "message-uuid",
                "project_id": "project",
                "user_uuid": "recipient",
                "payload": {"kind": "markdown", "content": "hello"}
            }
        })
    }

    /// Проверяет, что запрос страницы передаёт токен и строгое ограничение по позиции.
    #[test]
    fn pages_request_strict_cursor_and_bearer_token() {
        let client = RestClient::new(None).unwrap();
        let request = client
            .page_request(&owner(), "test-token", &cursor(42), PAGE_LIMIT)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.url().path(), EVENTS_PATH);
        assert_eq!(
            request.url().query_pairs().into_owned().collect::<Vec<_>>(),
            [
                ("epoch_version>".to_owned(), "42".to_owned()),
                ("epoch_generation".to_owned(), "epoch".to_owned()),
                ("page_limit".to_owned(), "100".to_owned())
            ]
        );
        let authorization = &request.headers()[reqwest::header::AUTHORIZATION];
        assert_eq!(authorization, "Bearer test-token");
        assert!(authorization.is_sensitive());
        assert_eq!(
            check_status(StatusCode::GONE),
            Err(SourceError::CursorPruned)
        );
    }

    /// Проверяет чтение событий и допустимость пропусков в их номерах.
    #[test]
    fn decodes_flat_events_and_allows_gaps_in_visible_versions() {
        let owner = owner();
        let mut update = message(100);
        update["action"] = json!("updated");
        update["payload"]["kind"] = json!("message.updated");
        update["payload"]["starred"] = json!(true);

        assert_eq!(
            decode_page(vec![message(20), update], &owner, &cursor(3)).unwrap(),
            [
                Event::MessageCreated {
                    read: None,
                    cursor: cursor(20),
                    message: Message {
                        id: "message-uuid".to_owned(),
                        body: MessageBody::Markdown("hello".to_owned()),
                    },
                    placement: None,
                    metadata: None,
                },
                Event::HistoryChanged {
                    cursor: cursor(100),
                    change: HistoryChange::Edit {
                        starred: Some(true),
                        reactions: None,
                        message: Message {
                            id: "message-uuid".to_owned(),
                            body: MessageBody::Markdown("hello".to_owned())
                        },
                        placement: None,
                    },
                }
            ]
        );
    }

    /// Сохраняет зашифрованное тело и точный UUID ключа из истории, создания и правки.
    #[test]
    fn history_and_events_decode_the_same_encrypted_message() {
        let id = Uuid::from_u128(20);
        let stream = Uuid::from_u128(21);
        let topic = Uuid::from_u128(22);
        let key_id = Uuid::from_u128(23);
        let author = Uuid::from_u128(24);
        // Повреждение конверта проверяется при расшифровке. Сообщение должно попасть в историю.
        let ciphertext = "not valid Base64";
        let payload = json!({"kind": "e2ee", "key_uuid": key_id, "content": ciphertext});
        let row: WireHistoryMessage = serde_json::from_value(json!({
            "uuid": id, "stream_uuid": stream, "topic_uuid": topic,
            "project_id": "project", "user_uuid": "recipient",
            "author_uuid": author, "created_at": "2026-01-01T10:00:00Z",
            "payload": payload
        }))
        .unwrap();
        let expected = MessageBody::Encrypted {
            key_id,
            ciphertext: ciphertext.to_owned(),
        };
        let parsed = row.into_history(&owner(), stream).unwrap().unwrap();
        assert_eq!((parsed.id, parsed.body), (id, expected.clone()));

        let mut create = message(1);
        create["payload"]["uuid"] = json!(id);
        create["payload"]["payload"] = payload;
        let mut edit = create.clone();
        edit["epoch_version"] = json!(2);
        edit["action"] = json!("updated");
        edit["payload"]["kind"] = json!("message.updated");
        let events = decode_page(vec![create, edit], &owner(), &cursor(0)).unwrap();
        let message = Message {
            id: id.to_string(),
            body: expected,
        };
        assert_eq!(
            events,
            [
                Event::MessageCreated {
                    read: None,
                    cursor: cursor(1),
                    message: message.clone(),
                    placement: None,
                    metadata: None,
                },
                Event::HistoryChanged {
                    cursor: cursor(2),
                    change: HistoryChange::Edit {
                        starred: None,
                        reactions: None,
                        message,
                        placement: None
                    },
                },
            ],
        );
    }

    /// Сверяет типизированный ответ в истории и realtime. Служебной записи баннер не положен.
    #[test]
    fn key_service_placement_is_typed_and_never_uses_public_id_as_canonical() {
        use crate::storage::KeyResponseTarget;

        let mut owner = owner();
        owner.user_id = Uuid::from_u128(110).to_string();
        let stream = Uuid::from_u128(111);
        let topic = Uuid::from_u128(112);
        let canonical = Uuid::from_u128(113);
        let public = Uuid::new_v5(&topic, canonical.to_string().as_bytes());
        let author = Uuid::from_u128(114);
        let target = KeyResponseTarget {
            key_uuid: Uuid::from_u128(115),
            request_message_uuid: Uuid::from_u128(116),
            sender_device_id: "old-electron-device".into(),
            recipient_device_id: "desktop-device".into(),
        };
        let payload = KeyServicePayload::Grant {
            target,
            content: "opaque envelope".into(),
        };
        let row = json!({
            "uuid": public, "stream_uuid": stream, "topic_uuid": topic,
            "project_id": owner.project_id, "user_uuid": owner.user_id,
            "author_uuid": author, "created_at": "2026-01-01T10:00:00Z",
            "source_name": "native", "payload": payload,
        });
        let history: WireHistoryMessage = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(
            history.into_history(&owner, stream).unwrap().unwrap().body,
            MessageBody::KeyService {
                payload: payload.clone(),
                canonical_id: None
            }
        );

        let mut snapshot = row;
        snapshot["kind"] = json!("message.created");
        snapshot["canonical_message_uuid"] = json!(canonical);
        snapshot["is_own"] = json!(false);
        snapshot["read"] = json!(false);
        let mut create = message(1);
        create["user_uuid"] = json!(owner.user_id);
        create["payload"] = snapshot;
        let (event, incoming) = wire_event(create.clone(), &owner, "epoch").unwrap();
        assert!(incoming.is_none());
        assert!(
            matches!(event, Event::MessageCreated { message, placement: Some(placement), .. }
            if message.id == public.to_string() && placement.topic_id == topic.to_string()
                && message.body == MessageBody::KeyService { payload, canonical_id: Some(canonical) })
        );
        create["payload"]["topic_uuid"] = json!(Uuid::from_u128(117));
        assert_eq!(
            wire_event(create, &owner, "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
    }

    /// Отклоняет неверный ключ E2EE и пропускает поля ещё неизвестных форматов.
    #[test]
    fn encryption_fields_only_affect_the_encrypted_format() {
        let mut create = message(1);
        create["payload"]["payload"] =
            json!({"kind": "e2ee", "key_uuid": "invalid", "content": "YQ=="});
        assert_eq!(
            wire_event(create.clone(), &owner(), "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
        create["payload"]["payload"]["kind"] = json!("unsupported");
        assert_eq!(
            wire_event(create, &owner(), "epoch").map(|(event, _)| event),
            Ok(Event::Checkpoint(cursor(1)))
        );
    }

    /// Проверяет общий счётчик, обновление другой папки и подмену владельца.
    #[test]
    fn decodes_folder_updates_for_the_current_owner() {
        let owner = owner();
        let mut event = json!({
            "schema_version": 1,
            "uuid": "event-uuid",
            "epoch_version": 15,
            "project_id": "project",
            "user_uuid": "recipient",
            "object_type": "folder",
            "action": "updated",
            "payload": {
                "kind": "folder.updated",
                "uuid": ALL_CHATS_FOLDER_ID,
                "project_id": "project",
                "user_uuid": "recipient",
                "unread_count": 30,
                "updated_at": "2026-11-13T14:30:00.123Z"
            }
        });
        assert_eq!(
            decode_page(vec![event.clone()], &owner, &cursor(14)).unwrap(),
            [Event::UnreadChanged {
                cursor: cursor(15),
                count: 30,
            },]
        );
        event["payload"]["user_uuid"] = json!("other");
        assert_eq!(
            decode_page(vec![event.clone()], &owner, &cursor(14)),
            Err(SourceError::InvalidResponse)
        );
        let personal = Uuid::from_u128(1);
        event["payload"]["user_uuid"] = json!("recipient");
        event["payload"]["uuid"] = json!(personal);
        assert_eq!(
            decode_page(vec![event.clone()], &owner, &cursor(14)).unwrap(),
            [Event::FolderChanged {
                cursor: cursor(15),
                change: FolderChange::Refresh(Some(personal)),
                sidebar: None,
            }]
        );
        event["action"] = json!("deleted");
        event["payload"] = json!({"kind":"folder.deleted", "uuid":personal});
        assert_eq!(
            decode_page(vec![event.clone()], &owner, &cursor(14)).unwrap(),
            [Event::FolderChanged {
                cursor: cursor(15),
                change: FolderChange::DeleteFolder(personal),
                sidebar: None,
            }]
        );
        event["object_type"] = json!("folder_item");
        event["payload"]["kind"] = json!("folder_item.deleted");
        assert_eq!(
            decode_page(vec![event.clone()], &owner, &cursor(14)).unwrap(),
            [Event::FolderChanged {
                cursor: cursor(15),
                change: FolderChange::DeleteItem(personal),
                sidebar: None,
            }]
        );
        event["object_type"] = json!("stream");
        event["action"] = json!("updated");
        event["payload"] = json!({"kind":"stream.updated", "uuid":personal, "is_archived":true});
        assert_eq!(
            decode_page(vec![event], &owner, &cursor(14)).unwrap(),
            [Event::FolderChanged {
                cursor: cursor(15),
                change: FolderChange::StreamChanged {
                    stream_id: personal,
                    archived: true
                },
                sidebar: None,
            }]
        );
    }

    /// Проверяет признаки сообщения, которые разрешают проверку правил уведомлений.
    #[test]
    fn only_incoming_unread_workspace_markdown_can_trigger_notification() {
        let mut owner = owner();
        owner.user_id = "ef59d055-6d90-4a63-9e32-0e7aac92bd03".into();
        let mut value = message(5);
        value["user_uuid"] = json!(owner.user_id);
        let payload = &mut value["payload"];
        payload["user_uuid"] = json!(owner.user_id);
        payload["source_name"] = json!("native");
        payload["author_uuid"] = json!("5ec0cc41-b59e-4b1c-96f0-8104180c09fb");
        payload["is_own"] = json!(false);
        payload["read"] = json!(false);
        payload["stream_uuid"] = json!("e4b290f4-9608-4103-a2a0-e55be0e21f5e");
        payload["topic_uuid"] = json!("32908e49-81f4-4c50-8bc3-2bb141038181");
        assert!(
            wire_event(value.clone(), &owner, "epoch")
                .unwrap()
                .1
                .is_some()
        );
        for (field, unsupported) in [
            ("is_own", json!(true)),
            ("read", json!(true)),
            ("source_name", json!("zulip")),
            ("author_uuid", json!(owner.user_id)),
            (
                "payload",
                json!({"kind": "e2ee", "key_uuid": Uuid::from_u128(1), "content": "YQ=="}),
            ),
        ] {
            let mut excluded = value.clone();
            excluded["payload"][field] = unsupported;
            assert!(wire_event(excluded, &owner, "epoch").unwrap().1.is_none());
        }
        // REST использует тот же разбор сообщения, но не передаёт данные для уведомлений.
        assert!(matches!(
            decode_page(vec![value], &owner, &cursor(4))
                .unwrap()
                .as_slice(),
            [Event::MessageCreated { .. }]
        ));
    }

    /// Проверяет, что неверное сообщение или чужие данные не продвигают позицию.
    #[test]
    fn refuses_malformed_created_messages_or_wrong_scope_before_advancing() {
        let owner = owner();
        let mut invalid = message(5);
        invalid["payload"]["payload"]["content"] = Value::Null;
        assert_eq!(
            decode_page(vec![message(4), invalid, message(6)], &owner, &cursor(3)),
            Err(SourceError::InvalidResponse)
        );

        let mut wrong_owner = message(4);
        wrong_owner["user_uuid"] = json!("other");
        assert_eq!(
            wire_event(wrong_owner, &owner, "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
        let mut wrong_project = message(4);
        wrong_project["payload"]["project_id"] = json!("other");
        assert_eq!(
            wire_event(wrong_project, &owner, "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
        assert_eq!(
            decode_page(vec![message(5), message(4)], &owner, &cursor(3)),
            Err(SourceError::InvalidResponse)
        );
        let mut future_schema = message(4);
        future_schema["schema_version"] = json!(2);
        assert_eq!(
            wire_event(future_schema, &owner, "epoch").map(|(event, _)| event),
            Err(SourceError::InvalidResponse)
        );
    }
}
