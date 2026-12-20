//! Проверяет, что поток событий следует входу и завершается вместе с профилем.

use std::{
    sync::{Arc, Mutex, mpsc as blocking_mpsc},
    time::Duration,
};

use futures::{future::BoxFuture, stream};
use tokio::{sync::mpsc, time::timeout};
use workspace_core::{
    context::SessionGeneration,
    messenger::MessengerSource,
    runtime::{EventSource, EventStream, SourceError, SourceSession},
    storage::Storage,
    sync::Sync as CoreSync,
};

use crate::{
    MobileAuth,
    session::tests::{auth_for_server, sign_in},
};

use super::*;

/// Удерживает закрытие потока, пока тест ставит пробуждение в очередь и завершает сессию.
type CloseGate = Arc<Mutex<Option<blocking_mpsc::Receiver<()>>>>;

/// После разрыва HTTPS сохранённая выдача применяется без нового события.
#[tokio::test]
async fn protected_key_retries_after_https_disconnect() {
    use rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        time::sleep,
    };
    use tokio_rustls::TlsAcceptor;
    use uuid::Uuid;
    use workspace_core::{
        messenger::encryption::{
            ChatKeyAddress, ChatKeyStore, EncryptionSession, GroupKey, MessageEncryption,
            grant::{GrantContext, RequestKeyPair, seal_group_key},
            key_exchange::StoredKeyRequest,
            key_service::{KeyResponseTarget, KeyServicePayload},
            store::{MemoryChatKeyRecords, StoredChatKeys},
        },
        storage::{
            HistoryEdge, HistoryMessage, HistoryMetadata, HistoryPageEdges, HistoryPageTarget,
            HistoryScope, HistoryTime, MessageBody,
        },
    };

    const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
    const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
    const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth = auth_for_server(Some(format!("https://{}", listener.local_addr().unwrap())));
    let user = Uuid::new_v4();
    let issuer = Uuid::new_v4();
    let owner = sign_in(&auth, &user.to_string());
    let generation = auth.snapshot()[0].generation;
    let device = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let stream = Uuid::new_v4();
    let topic = Uuid::new_v4();
    let key_id = Uuid::new_v4();
    let canonical = Uuid::new_v4();
    let request_id = Uuid::new_v5(&topic, canonical.to_string().as_bytes());
    let response_id = Uuid::new_v4();
    let pair = RequestKeyPair::generate().unwrap();
    let public = pair.public_key();
    let key = GroupKey::from_bytes([7; 32]);
    let sender_id = sender.to_string();
    let device_id = device.to_string();
    let content = seal_group_key(
        &key,
        public,
        GrantContext {
            stream_id: stream,
            key_id,
            request_id,
            sender_device_id: &sender_id,
            recipient_device_id: &device_id,
        },
    )
    .unwrap();
    let address = ChatKeyAddress {
        owner: owner.clone(),
        device_id: device,
        stream_id: stream,
        key_id,
    };
    let store = Arc::new(StoredChatKeys::new(MemoryChatKeyRecords::default()));
    store
        .save_request(
            &address,
            topic,
            &StoredKeyRequest {
                canonical_id: canonical,
                confirmed_request_id: None,
                device_name: "test".into(),
                pair,
                recovery: None,
            },
        )
        .unwrap();
    let storage = Arc::new(Storage::in_memory().unwrap());
    let scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(topic),
    };
    let row = HistoryMessage {
        id: response_id,
        stream_id: stream,
        topic_id: topic,
        body: MessageBody::KeyService {
            canonical_id: None,
            payload: KeyServicePayload::Grant {
                target: KeyResponseTarget {
                    key_uuid: key_id,
                    request_message_uuid: request_id,
                    sender_device_id: sender_id.clone(),
                    recipient_device_id: device_id.clone(),
                },
                content: content.clone(),
            },
        },
        metadata: HistoryMetadata {
            native_source: None,
            author_id: Some(issuer),
            created_at: HistoryTime::parse("1970-01-01T00:00:02Z").unwrap(),
            updated_at: None,
        },
        starred: None,
        read: None,
        reactions: Vec::new(),
    };
    let sync = Arc::new(CoreSync::new(auth, storage));
    let guard = sync
        .prepare_history_page(&owner, generation, scope, HistoryPageTarget::New)
        .unwrap()
        .unwrap();
    sync.save_history_page(
        guard,
        &[row],
        HistoryPageEdges::New {
            older: HistoryEdge::End,
            newer: HistoryEdge::End,
        },
    )
    .unwrap();
    let source = Arc::new(
        MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref())
            .unwrap(),
    );
    let encryption = Arc::new(MessageEncryption::new(store.clone()));
    encryption
        .select_session(Some(EncryptionSession {
            owner,
            generation,
            device_id: device,
        }))
        .unwrap();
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
    let (disconnected, received_disconnect) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(tls.accept(socket).await.unwrap());
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        drop(socket);
        disconnected.send(()).unwrap();
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(tls.accept(socket).await.unwrap());
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let path = line.split_whitespace().nth(1).unwrap().to_owned();
            loop {
                line.clear();
                socket.read_line(&mut line).await.unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let body = if path.contains(&response_id.to_string()) {
                json!({"uuid":response_id,"stream_uuid":stream,"topic_uuid":topic,
                    "project_id":"project","user_uuid":user,"author_uuid":issuer,"source_name":"native",
                    "payload":{"kind":"key_grant","key_uuid":key_id,"request_message_uuid":request_id,
                        "sender_device_id":sender_id,"recipient_device_id":device_id,"content":content}})
            } else if path.contains(&request_id.to_string()) {
                json!({"uuid":request_id,"stream_uuid":stream,"topic_uuid":topic,
                    "project_id":"project","user_uuid":user,"author_uuid":user,"source_name":"native",
                    "payload":{"kind":"key_request","key_uuid":key_id,"device_id":device_id,
                        "device_name":"test","public_key":public.to_base64()}})
            } else if path.contains("/stream_bindings/") {
                json!([])
            } else if path.contains("/stream_topics/") {
                json!({"uuid":topic,"stream_uuid":stream,"project_id":"project","user_uuid":user,
                    "notification_mode":"default"})
            } else if path.contains("/streams/") {
                json!({"uuid":stream,"project_id":"project","user_uuid":user,"source_name":"native",
                    "private":false,"is_archived":false,"encryption":true,"owner":issuer,
                    "allow_key_sharing_by_holders":false,"notification_mode":"all_messages"})
            } else {
                panic!("unexpected test route");
            }
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    let worker = tokio::spawn(receive_keys(source, sync, encryption));
    timeout(Duration::from_secs(5), received_disconnect)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(10), async {
        loop {
            if store.load(&address).unwrap().is_some() {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("повтор должен сохранить выдачу без нового события");
    assert!(store.load(&address).unwrap().unwrap().as_bytes() == key.as_bytes());
    worker.abort();
    server.abort();
}

/// Записывает открытие и закрытие потока с поколением сессии.
struct TestSource {
    changes: mpsc::UnboundedSender<(SessionGeneration, bool)>, // События наблюдателя теста.
    close_gate: CloseGate, // Удерживает одно закрытие, когда этого требует тест.
}

impl EventSource for TestSource {
    /// Даёт потоку свой ключ в Runtime.
    fn id(&self) -> &str {
        "test-profile"
    }

    /// Отмечает открытие и оставляет поток ждать событий до отмены из Core.
    fn connect(&self, session: SourceSession) -> BoxFuture<'_, Result<EventStream, SourceError>> {
        let changes = self.changes.clone();
        let close_gate = self.close_gate.clone();
        Box::pin(async move {
            let generation = session.generation;
            changes.send((generation, true)).unwrap();
            let connection = Connection {
                generation,
                changes,
                close_gate,
            };
            let stream: EventStream = Box::pin(stream::poll_fn(move |cx| connection.wait(cx)));
            Ok(stream)
        })
    }
}

/// Отмечает момент освобождения соединения.
struct Connection {
    generation: SessionGeneration, // Вход, который открыл поток.
    changes: mpsc::UnboundedSender<(SessionGeneration, bool)>, // События наблюдателя теста.
    close_gate: CloseGate,         // Позволяет отложить завершение потока.
}

impl Connection {
    /// Оставляет поток открытым и ждёт отмены.
    fn wait<T>(&self, _: &mut std::task::Context<'_>) -> std::task::Poll<Option<T>> {
        std::task::Poll::Pending
    }
}

impl Drop for Connection {
    /// Передаёт наблюдателю событие закрытия потока соединения.
    fn drop(&mut self) {
        let close_gate = self.close_gate.lock().unwrap().take();
        let _ = self.changes.send((self.generation, false));
        if let Some(close_gate) = close_gate {
            close_gate
                .recv_timeout(Duration::from_secs(5))
                .expect("тест освободил поток");
        }
    }
}

/// Один Runtime следует за входами того же Auth и освобождает соединение до возврата из close.
#[tokio::test]
async fn profile_realtime_follows_auth_and_stops_before_close_returns() {
    let auth = auth_for_server(Some("https://127.0.0.1:1".into()));
    let storage = Arc::new(Storage::in_memory().unwrap());
    let source = MessengerSource::new().unwrap();
    let sync = Arc::new(CoreSync::new(auth.clone(), storage.clone()));
    let (observed, mut changes) = mpsc::unbounded_channel();
    let close_gate = CloseGate::default();
    let realtime = Runtime::new(
        sync,
        vec![Arc::new(TestSource {
            changes: observed,
            close_gate: close_gate.clone(),
        })],
    )
    .unwrap();
    let runtime =
        ProfileRuntime::start(auth.clone(), source.catalog(storage), realtime, None).unwrap();
    let mobile = MobileAuth::with_profile(auth.clone(), Some(runtime), None);

    let owner = sign_in(&auth, "alice");
    let first = auth.snapshot()[0].generation;
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("первый вход"),
        Some((first, true)),
    );

    mobile.wake_realtime().unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("закрытие старого потока после возврата"),
        Some((first, false)),
    );
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("новый поток того же входа"),
        Some((first, true)),
    );

    let (release, hold_close) = blocking_mpsc::channel();
    *close_gate.lock().unwrap() = Some(hold_close);
    mobile.wake_realtime().unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("закрытие потока перед выходом"),
        Some((first, false)),
    );
    // Runtime ещё занят закрытием потока. Второй сигнал заполняет очередь, третий сливается с ним.
    mobile.wake_realtime().unwrap();
    mobile.wake_realtime().unwrap();
    mobile.logout(owner.into(), first.0).await.unwrap();
    release.send(()).unwrap();

    sign_in(&auth, "alice");
    let second = auth.snapshot()[0].generation;
    assert_ne!(first, second);
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("повторный вход"),
        Some((second, true)),
    );

    mobile.close();
    assert_eq!(mobile.wake_realtime(), Err(SessionError::Closed));
    assert_eq!(changes.try_recv(), Ok((second, false)));
    assert_eq!(
        changes.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    );
}
