//! Проверяет ограничение REST-страниц журнала на локальном HTTPS-сервере.

use std::{sync::Arc, time::Duration};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use super::*;
use crate::context::AccountId;

const CA: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../../tests/fixtures/tls/localhost-key.pem");

/// Создаёт позицию тестового журнала с заданным номером.
fn cursor(version: u64) -> Cursor {
    Cursor {
        epoch_generation: "epoch".to_owned(),
        epoch_version: version,
    }
}

/// Создаёт корректное событие обновления профиля для тестового получателя.
fn user_updated(version: u64) -> Value {
    serde_json::json!({
        "schema_version": 1,
        "uuid": "event",
        "epoch_generation": "epoch",
        "epoch_version": version,
        "project_id": "project",
        "user_uuid": "recipient",
        "object_type": "user",
        "action": "updated",
        "payload": {
            "kind": "user.updated",
            "uuid": Uuid::from_u128(4),
            "username": "one",
        }
    })
}

/// Создаёт HTTPS-клиент с локальным сертификатом и контекстом тестового владельца.
async fn setup() -> (RestClient, OwnerContext, TcpListener, TlsAcceptor) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let owner = OwnerContext {
        account_id: AccountId("local".into()),
        server: format!("https://{}", listener.local_addr().unwrap()),
        organization_id: "org".into(),
        project_id: "project".into(),
        user_id: "recipient".into(),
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
    let client =
        RestClient::new(Some(CertificateDer::from_pem_slice(CA).unwrap().as_ref())).unwrap();
    (client, owner, listener, tls)
}

/// Принимает один запрос и возвращает его page_limit из строки запроса.
async fn accept_request(
    tls: &TlsAcceptor,
    listener: &TcpListener,
) -> (
    BufReader<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>,
    usize,
) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(tls.accept(socket).await.unwrap());
    let mut request = String::new();
    stream.read_line(&mut request).await.unwrap();
    let limit = request
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('&')
        .find_map(|part| part.strip_prefix("page_limit="))
        .unwrap()
        .parse()
        .unwrap();
    loop {
        request.clear();
        assert!(stream.read_line(&mut request).await.unwrap() > 0);
        if request == "\r\n" {
            break;
        }
    }
    (stream, limit)
}

/// Отправляет тело чанками, не задавая Content-Length.
async fn send_chunked(
    stream: &mut BufReader<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>,
    body: &[u8],
) {
    let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n";
    if stream.get_mut().write_all(head).await.is_err() {
        return;
    }
    for chunk in body.chunks(64 * 1024) {
        let header = format!("{:x}\r\n", chunk.len());
        if stream.get_mut().write_all(header.as_bytes()).await.is_err()
            || stream.get_mut().write_all(chunk).await.is_err()
            || stream.get_mut().write_all(b"\r\n").await.is_err()
        {
            return;
        }
    }
    let _ = stream.get_mut().write_all(b"0\r\n\r\n").await;
    let _ = stream.get_mut().shutdown().await;
}

/// Сверхлимитный Content-Length уменьшает запрос; следующая chunked-страница продвигается.
#[tokio::test]
async fn oversized_length_retries_same_cursor_with_smaller_page() {
    let (client, owner, listener, tls) = setup().await;
    let server = tokio::spawn(async move {
        let (mut first, limit) = accept_request(&tls, &listener).await;
        assert_eq!(limit, 100);
        first
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 8388609\r\n\r\n")
            .await
            .unwrap();
        let _ = first.get_mut().shutdown().await;

        let (mut second, limit) = accept_request(&tls, &listener).await;
        assert_eq!(limit, 50);
        let event = user_updated(8);
        send_chunked(
            &mut second,
            serde_json::to_string(&vec![event]).unwrap().as_bytes(),
        )
        .await;
    });
    let cursor = cursor(7);
    let mut limit = 100;
    let events = timeout(
        Duration::from_secs(5),
        client.page(&owner, "token", &cursor, &mut limit),
    )
    .await
    .unwrap()
    .unwrap();
    server.await.unwrap();
    assert_eq!(limit, 50);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].cursor().epoch_version, 8);
}

/// Одна слишком большая chunked-строка возвращает ошибку, не меняя позицию журнала.
#[tokio::test]
async fn oversized_single_chunked_row_rejects_without_advancing_cursor() {
    let (client, owner, listener, tls) = setup().await;
    let server = tokio::spawn(async move {
        let (mut stream, limit) = accept_request(&tls, &listener).await;
        assert_eq!(limit, 1);
        let mut event = user_updated(8);
        event["oversized"] = serde_json::json!("x".repeat(8 * 1024 * 1024));
        send_chunked(
            &mut stream,
            serde_json::to_string(&vec![event]).unwrap().as_bytes(),
        )
        .await;
    });
    let cursor = cursor(7);
    let mut limit = 1;
    assert_eq!(
        timeout(
            Duration::from_secs(5),
            client.page(&owner, "token", &cursor, &mut limit),
        )
        .await
        .unwrap()
        .unwrap_err(),
        SourceError::InvalidResponse
    );
    server.await.unwrap();
    assert_eq!(cursor.epoch_version, 7);
    assert_eq!(limit, 1);
}
