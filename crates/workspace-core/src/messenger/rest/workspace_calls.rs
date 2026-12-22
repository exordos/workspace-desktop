//! Выполняет HTTP-команды встреч и проверяет ответы до передачи в Core.

use reqwest::{
    StatusCode, Url,
    header::{ACCEPT, ETAG, IF_MATCH},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    context::OwnerContext,
    messenger::calls::{WorkspaceCallError, WorkspaceMeet},
    runtime::SourceError,
};

use super::{RestClient, check_status, request_error, workspace_origin};

const MEETS: &str = "/api/workspace/v1/calls/meets/";

/// Ответ входа содержит отдельный секрет RTC.
#[derive(Deserialize)]
struct JoinResponse {
    rtc_url: String,      // Адрес сервера RTC.
    access_token: String, // Секрет доступа к комнате.
}

/// Проверяет принадлежность встречи ожидаемому проекту и теме.
fn check_meet(
    meet: &WorkspaceMeet,
    owner: &OwnerContext,
    topic: Option<Uuid>,
    id: Option<Uuid>,
) -> Result<(), SourceError> {
    if meet.uuid.is_nil()
        || meet.topic_uuid.is_nil()
        || meet.project_id != owner.project_id
        || topic.is_some_and(|topic| topic != meet.topic_uuid)
        || id.is_some_and(|id| id != meet.uuid)
    {
        return Err(SourceError::InvalidResponse);
    }
    Ok(())
}

/// Принимает только защищённый адрес RTC без встроенных учётных данных.
fn rtc_url(raw: &str) -> Result<Url, SourceError> {
    let url = Url::parse(raw).map_err(|_| SourceError::InvalidResponse)?;
    if url.scheme() != "wss"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(SourceError::InvalidResponse);
    }
    Ok(url)
}

/// Проверяет версию входа для последующего условного выхода.
fn grant_etag(raw: &str) -> Result<String, SourceError> {
    if raw.len() != 38 {
        return Err(SourceError::InvalidResponse);
    }
    let _id = raw
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|id| !id.is_nil())
        .ok_or(SourceError::InvalidResponse)?;
    Ok(raw.to_owned())
}

impl RestClient {
    /// Проверяет видимость нативного стрима и точной темы без отправки сообщения.
    pub(in crate::messenger) async fn resolve_workspace_call_topic(
        &self,
        owner: &OwnerContext,
        token: &str,
        scope: crate::storage::HistoryScope,
    ) -> Result<Uuid, WorkspaceCallError> {
        let stream = self
            .stream_access(owner, token, scope.stream_id)
            .await
            .map_err(|_| WorkspaceCallError::Rejected)?;
        super::check_explicit_owner(
            owner,
            stream.project_id.as_deref(),
            stream.user_uuid.as_deref(),
        )?;
        if stream.is_archived
            || stream
                .source_name
                .as_deref()
                .is_some_and(|source| source != "native")
            || !matches!(stream.encryption, Some(serde_json::Value::Bool(_)))
            || (stream.direct_user_uuid.is_some() && !stream.is_direct())
        {
            return Err(WorkspaceCallError::Rejected);
        }
        let direct = stream.is_direct();
        let topic = scope
            .topic_id
            .or_else(|| {
                direct
                    .then(|| {
                        stream
                            .default_topic_uuid
                            .as_ref()
                            .and_then(serde_json::Value::as_str)
                            .and_then(super::parse_uuid)
                    })
                    .flatten()
            })
            .filter(|id| !id.is_nil())
            .ok_or(WorkspaceCallError::InvalidReference)?;
        let row = self
            .topic_access(owner, token, scope.stream_id, topic)
            .await
            .map_err(|_| WorkspaceCallError::Rejected)?;
        super::check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())?;
        if row.is_done != Some(false) && !(direct && row.is_done.is_none()) {
            return Err(WorkspaceCallError::Rejected);
        }
        Ok(topic)
    }

    /// Загружает встречи выбранной темы.
    pub(in crate::messenger) async fn workspace_topic_meets(
        &self,
        owner: &OwnerContext,
        token: &str,
        topic: Uuid,
    ) -> Result<Vec<WorkspaceMeet>, WorkspaceCallError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(MEETS);
        let response = self
            .read
            .get(url)
            .query(&[("topic_uuid", topic)])
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .send()
            .await
            .map_err(request_error)?;
        check_status(response.status())?;
        let meets: Vec<WorkspaceMeet> = response.json().await.map_err(request_error)?;
        let mut ids = std::collections::HashSet::new();
        for meet in &meets {
            check_meet(meet, owner, Some(topic), None)?;
            if !ids.insert(meet.uuid) {
                return Err(SourceError::InvalidResponse.into());
            }
        }
        Ok(meets)
    }

    /// Читает встречу по UUID. Удалённая встреча отсутствует.
    pub(in crate::messenger) async fn get_workspace_meet(
        &self,
        owner: &OwnerContext,
        token: &str,
        id: Uuid,
    ) -> Result<Option<WorkspaceMeet>, WorkspaceCallError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!("{MEETS}{id}"));
        let response = self
            .read
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .send()
            .await
            .map_err(request_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        check_status(response.status())?;
        let meet: WorkspaceMeet = response.json().await.map_err(request_error)?;
        check_meet(&meet, owner, None, Some(id))?;
        Ok(Some(meet))
    }

    /// Создаёт встречу одним запросом с UUID вызывающей стороны.
    pub(in crate::messenger) async fn create_workspace_meet(
        &self,
        owner: &OwnerContext,
        token: &str,
        topic: Uuid,
        id: Uuid,
    ) -> Result<WorkspaceMeet, WorkspaceCallError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(MEETS);
        let response = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&json!({"uuid": id, "topic_uuid": topic}))
            .send()
            .await
            .map_err(request_error)?;
        if response.status() == StatusCode::CONFLICT {
            let meet = self
                .get_workspace_meet(owner, token, id)
                .await?
                .ok_or(WorkspaceCallError::Rejected)?;
            check_meet(&meet, owner, Some(topic), Some(id))?;
            return Ok(meet);
        }
        if !response.status().is_success() {
            check_status(response.status())?;
        }
        let meet: WorkspaceMeet = response.json().await.map_err(request_error)?;
        check_meet(&meet, owner, Some(topic), Some(id))?;
        Ok(meet)
    }

    /// Выполняет один вход и проверяет выданный доступ.
    pub(in crate::messenger) async fn join_workspace_meet(
        &self,
        owner: &OwnerContext,
        token: &str,
        id: Uuid,
        device: Uuid,
    ) -> Result<(Url, Zeroizing<String>, String), WorkspaceCallError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!("{MEETS}{id}/actions/join/invoke"));
        let response = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&json!({"device_uuid": device}))
            .send()
            .await
            .map_err(request_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(WorkspaceCallError::Ended);
        }
        if matches!(
            response.status(),
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ) {
            return Err(WorkspaceCallError::Rejected);
        }
        if !response.status().is_success() {
            check_status(response.status())?;
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or(SourceError::InvalidResponse)
            .and_then(grant_etag);
        let etag = match etag {
            Ok(etag) => etag,
            Err(error) => {
                // Без версии безопасный выход невозможен. Не отправляем безусловный leave.
                log::warn!(
                    "Workspace call join succeeded without a valid ETag; conditional cleanup unavailable"
                );
                return Err(error.into());
            }
        };
        let grant = async {
            let result: JoinResponse = response.json().await.map_err(request_error)?;
            let access = Zeroizing::new(result.access_token);
            if access.trim().is_empty() {
                return Err(SourceError::InvalidResponse);
            }
            Ok((rtc_url(&result.rtc_url)?, access))
        }
        .await;
        match grant {
            Ok((url, access)) => Ok((url, access, etag)),
            Err(error) => {
                // Вход уже создан. Закрываем только выданную сервером версию.
                let _ = self
                    .leave_workspace_meet(owner, token, id, device, &etag)
                    .await;
                Err(error.into())
            }
        }
    }

    /// Завершает вход с исходной версией, защищая более новое подключение.
    pub(in crate::messenger) async fn leave_workspace_meet(
        &self,
        owner: &OwnerContext,
        token: &str,
        id: Uuid,
        device: Uuid,
        etag: &str,
    ) -> Result<(), WorkspaceCallError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!("{MEETS}{id}/actions/leave/invoke"));
        let response = self
            .send
            .post(url)
            .timeout(std::time::Duration::from_secs(5))
            .header(ACCEPT, "application/json")
            .header(IF_MATCH, etag)
            .bearer_auth(token)
            .json(&json!({"device_uuid": device}))
            .send()
            .await
            .map_err(request_error)?;
        if matches!(
            response.status(),
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ) {
            return Err(WorkspaceCallError::Rejected);
        }
        if !response.status().is_success() {
            check_status(response.status())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{grant_etag, rtc_url};

    /// Проверяет ограничения адреса и версии входа.
    #[test]
    fn validates_grant() {
        assert!(rtc_url("wss://rtc.example/room").is_ok());
        for url in [
            "ws://rtc.example",
            "wss://user@rtc.example",
            "wss://rtc.example?token=x",
            "wss://rtc.example/#x",
        ] {
            assert!(rtc_url(url).is_err());
        }
        assert!(grant_etag("\"ba63b2f7-7730-40e1-b04b-1058d05707a9\"").is_ok());
        assert!(grant_etag("*").is_err());
    }
}

#[cfg(test)]
mod http_tests {
    //! Проверяет повтор создания и условный выход через локальный HTTPS.
    use super::{RestClient, WorkspaceCallError};
    use crate::context::{AccountId, OwnerContext};
    use rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    use tokio_rustls::TlsAcceptor;
    use uuid::Uuid;

    const CA: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/ca.pem");
    const CERT: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/localhost.pem");
    const KEY: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/localhost-key.pem");

    /// Проверяет сверку UUID после 409 и передачу исходного ETag при выходе.
    #[tokio::test]
    async fn create_retry_and_late_leave() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let id = Uuid::from_u128(1);
        let topic = Uuid::from_u128(2);
        let device = Uuid::from_u128(3);
        let owner = OwnerContext {
            account_id: AccountId("test".into()),
            server: format!(
                "https://localhost:{}",
                listener.local_addr().unwrap().port()
            ),
            organization_id: "org".into(),
            project_id: Uuid::from_u128(4).to_string(),
            user_id: "user".into(),
        };
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        let tls = TlsAcceptor::from(Arc::new(config));
        let client = Arc::new(
            RestClient::new(Some(CertificateDer::from_pem_slice(CA).unwrap().as_ref())).unwrap(),
        );
        let meet = json!({"uuid":id,"topic_uuid":topic,"project_id":owner.project_id,
            "created_at":"now","updated_at":"now"});
        let etag = "\"BA63B2F7-7730-40E1-B04B-1058D05707A9\"";
        let (dispatched_tx, dispatched_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut dispatched_tx = Some(dispatched_tx);
            let steps: Vec<(String, Option<Value>, &str, Value, &str)> = vec![
                (
                    "POST /api/workspace/v1/calls/meets/".into(),
                    Some(json!({"uuid":id,"topic_uuid":topic})),
                    "409 Conflict",
                    json!({}),
                    "",
                ),
                (
                    format!("GET /api/workspace/v1/calls/meets/{id}"),
                    None,
                    "200 OK",
                    meet,
                    "",
                ),
                (
                    format!("POST /api/workspace/v1/calls/meets/{id}/actions/join/invoke"),
                    Some(json!({"device_uuid":device})),
                    "200 OK",
                    json!({"rtc_url":"wss://rtc.example","access_token":"secret"}),
                    etag,
                ),
                (
                    format!("POST /api/workspace/v1/calls/meets/{id}/actions/leave/invoke"),
                    Some(json!({"device_uuid":device})),
                    "412 Precondition Failed",
                    json!({}),
                    "",
                ),
                (
                    format!("POST /api/workspace/v1/calls/meets/{id}/actions/join/invoke"),
                    Some(json!({"device_uuid":device})),
                    "200 OK",
                    json!({"rtc_url":"wss://rtc.example","access_token":"secret"}),
                    etag,
                ),
                (
                    format!("POST /api/workspace/v1/calls/meets/{id}/actions/leave/invoke"),
                    Some(json!({"device_uuid":device})),
                    "200 OK",
                    json!({}),
                    "",
                ),
                (
                    format!("GET /api/workspace/v1/calls/meets/{id}"),
                    None,
                    "503 Service Unavailable",
                    json!({}),
                    "",
                ),
                (
                    format!("GET /api/workspace/v1/calls/meets/{id}"),
                    None,
                    "404 Not Found",
                    json!({}),
                    "",
                ),
                (
                    format!("POST /api/workspace/v1/calls/meets/{id}/actions/join/invoke"),
                    Some(json!({"device_uuid":device})),
                    "404 Not Found",
                    json!({}),
                    "",
                ),
            ];
            for (index, (line, body, status, response, tag)) in steps.into_iter().enumerate() {
                let (socket, _) = listener.accept().await.unwrap();
                let socket = tls.accept(socket).await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut first = String::new();
                socket.read_line(&mut first).await.unwrap();
                assert!(first.starts_with(&format!("{line} HTTP/1.1")));
                if index == 4 {
                    let _ = dispatched_tx.take().unwrap().send(());
                }
                let mut length = 0;
                let mut headers = String::new();
                loop {
                    let mut header = String::new();
                    socket.read_line(&mut header).await.unwrap();
                    if header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    headers.push_str(&header);
                }
                if line.contains("leave/invoke") {
                    assert!(
                        headers
                            .lines()
                            .any(|h| h.eq_ignore_ascii_case(&format!("if-match: {etag}"))
                                && h.ends_with(etag))
                    );
                }
                let mut bytes = vec![0; length];
                socket.read_exact(&mut bytes).await.unwrap();
                if let Some(body) = body {
                    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), body);
                }
                let response = response.to_string();
                let tag = if tag.is_empty() {
                    String::new()
                } else {
                    format!("ETag: {tag}\r\n")
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\n{tag}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{response}",
                    response.len()
                );
                socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        });
        assert_eq!(
            client
                .create_workspace_meet(&owner, "token", topic, id)
                .await
                .unwrap()
                .uuid,
            id
        );
        let (_, _, tag) = client
            .join_workspace_meet(&owner, "token", id, device)
            .await
            .unwrap();
        assert_eq!(tag, etag);
        assert!(matches!(
            client
                .leave_workspace_meet(&owner, "token", id, device, &tag)
                .await,
            Err(WorkspaceCallError::Rejected)
        ));
        // Отменяем ожидание после отправки join. Worker обязан закрыть выданный вход.
        let (result, release, completed) = crate::messenger::calls::start_workspace_join(
            client.clone(),
            owner.clone(),
            zeroize::Zeroizing::new("token".into()),
            id,
            device,
        );
        dispatched_rx.await.unwrap();
        drop(result);
        drop(release);
        completed.await.unwrap().unwrap();
        assert!(matches!(
            client.get_workspace_meet(&owner, "token", id).await,
            Err(WorkspaceCallError::Source(crate::runtime::SourceError::Temporary))
        ));
        assert!(client.get_workspace_meet(&owner, "token", id).await.unwrap().is_none());
        assert!(matches!(
            client.join_workspace_meet(&owner, "token", id, device).await,
            Err(WorkspaceCallError::Ended)
        ));
        server.await.unwrap();
    }
}

#[cfg(test)]
mod payload_tests {
    //! Проверяет карточку, которую одинаково разбирают история и realtime.
    use super::super::WireMessageBody;
    use crate::storage::MessageBody;
    use serde_json::json;
    use uuid::Uuid;

    /// Принимает UUID встречи и отклоняет повреждённую карточку.
    #[test]
    fn call_payload_is_typed() {
        let id = Uuid::from_u128(42);
        let wire: WireMessageBody =
            serde_json::from_value(json!({"kind":"call","meet_uuid":id})).unwrap();
        assert_eq!(
            wire.into_message_body(None).unwrap(),
            Some(MessageBody::Call(id))
        );
        let wire: WireMessageBody =
            serde_json::from_value(json!({"kind":"call","meet_uuid":"invalid"})).unwrap();
        assert!(wire.into_message_body(None).is_err());
    }
}
