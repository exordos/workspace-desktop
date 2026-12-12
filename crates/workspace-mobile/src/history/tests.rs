//! Проверяет подписку истории через Core, TLS и отдельный профиль в памяти.

use std::{future::Future, time::Duration};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use workspace_core::{
    messenger::SOURCE_ID,
    runtime::Runtime,
    storage::{
        Cursor, HistoryChange, HistoryMetadata, HistoryTime, Message, MessageBody,
        MessagePlacement, Storage,
    },
    sync::Event,
};

use crate::{
    MobileAuth,
    profile_runtime::ProfileRuntime,
    session::tests::{auth_for_project, sign_in},
};

use super::*;

#[cfg(unix)]
mod attachment_upload_tests;
mod received_attachment_tests;

const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
const PROJECT: &str = "00000000-0000-0000-0000-0000000000cc";
const CHAT: &str = "00000000-0000-0000-0000-000000000001";
const TOPIC: &str = "00000000-0000-0000-0000-000000000002";
const FIRST: &str = "00000000-0000-0000-0000-000000000003";
const LAST: &str = "00000000-0000-0000-0000-000000000004";
const ALICE: &str = "00000000-0000-0000-0000-00000000000a";
const BORIS: &str = "00000000-0000-0000-0000-00000000000b";

/// Локальный REST-сервер. Тест выдаёт ответы, когда запросы доходят до него.
struct Api {
    listener: TcpListener, // Один HTTPS-порт на тест.
    tls: TlsAcceptor,      // TLS с сертификатом из общих фикстур Core.
}

type Socket = TlsStream<tokio::net::TcpStream>;

impl Api {
    /// Создаёт TLS-сервер и профиль приложения с тем же центром сертификации.
    async fn profile() -> (Self, Auth, MobileAuth) {
        let (api, auth, mobile, _, _) = Self::profile_for_project(None).await;
        (api, auth, mobile)
    }

    /// При необходимости также запускает общий каталог, который проверяет UUID проекта.
    async fn profile_for_project(
        project: Option<&'static str>,
    ) -> (Self, Auth, MobileAuth, Arc<CoreSync>, Arc<Storage>) {
        Self::profile_with_cache(project, None).await
    }

    /// Выбирает временный кэш для проверок чтения файлов.
    async fn profile_with_cache(
        project: Option<&'static str>,
        cache: Option<&std::path::Path>,
    ) -> (Self, Auth, MobileAuth, Arc<CoreSync>, Arc<Storage>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("https://{}", listener.local_addr().unwrap());
        let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        let auth = auth_for_project(Some(server), project);
        let source =
            MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref())
                .unwrap();
        let storage = Arc::new(Storage::in_memory().unwrap());
        let sync = Arc::new(match cache {
            Some(cache) => CoreSync::with_media_cache(
                auth.clone(),
                storage.clone(),
                cache.to_owned(),
                Default::default(),
            )
            .unwrap(),
            None => CoreSync::new(auth.clone(), storage.clone()),
        });
        let runtime = project.map(|_| {
            let realtime = Runtime::new(sync.clone(), vec![]).unwrap();
            ProfileRuntime::start(auth.clone(), source.catalog(storage.clone()), realtime).unwrap()
        });
        let services = HistoryServices {
            previews: cache
                .map(|path| Arc::new(preview_directory::PreviewDirectory::open(path).unwrap())),
            folders: source.folders(storage.clone()),
            source: Arc::new(source),
            sync: sync.clone(),
        };
        let mobile = MobileAuth::with_profile(auth.clone(), runtime, Some(services));
        (
            Self {
                listener,
                tls: TlsAcceptor::from(Arc::new(tls)),
            },
            auth,
            mobile,
            sync,
            storage,
        )
    }

    /// Проверяет маршрут и принадлежность запроса без вывода заголовков.
    async fn request(&self, user: &str, path_suffix: &str, marker: Option<&str>) -> Socket {
        let (path, query, socket) = self.next_request(user).await;
        assert!(
            path.ends_with(path_suffix),
            "запрошен {path}, ожидался {path_suffix}"
        );
        let actual_marker = query
            .split('&')
            .find_map(|part| part.strip_prefix("page_marker="));
        assert_eq!(actual_marker, marker);
        if path_suffix == "/messages/" {
            assert!(query.contains(&format!("stream_uuid={CHAT}")));
            assert!(query.contains("sort_dir=desc"));
        }
        socket
    }

    /// Принимает любой из параллельных запросов каталога и сверяет токен владельца.
    async fn next_request(&self, user: &str) -> (String, String, Socket) {
        let (socket, _) = step("подключение к локальному HTTPS", self.listener.accept())
            .await
            .unwrap();
        let mut reader = BufReader::new(
            step("согласование TLS", self.tls.accept(socket))
                .await
                .unwrap(),
        );
        let mut line = String::new();
        step("строка HTTP-запроса", reader.read_line(&mut line))
            .await
            .unwrap();
        let target = line.split_whitespace().nth(1).unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let (path, query) = (path.to_owned(), query.to_owned());
        let expected = format!("Bearer access-{user}");
        let mut matched = false;
        loop {
            line.clear();
            step("заголовки HTTP-запроса", reader.read_line(&mut line))
                .await
                .unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("authorization")
            {
                matched = value.trim() == expected;
            }
        }
        assert!(matched, "запрос пошёл от другого владельца");
        (path, query, reader.into_inner())
    }

    /// Возвращает подтверждение доступа к личному чату.
    async fn allow(&self, user: &str) {
        let request = self.request(user, &format!("/streams/{CHAT}"), None).await;
        let body = format!(
            r#"{{"uuid":"{CHAT}","private":true,"is_archived":false,"direct_user_uuid":"{BORIS}","notification_mode":"all_messages","project_id":"project","user_uuid":"{user}"}}"#
        );
        Self::reply(request, "200 OK", None, &body).await;
    }

    /// Разрешает обычную отправку в указанную тему личного чата с заданным источником.
    async fn allow_target(&self, user: &str, topic: &str, source: &str) {
        let request = self.request(user, &format!("/streams/{CHAT}"), None).await;
        Self::reply_target(request, user, topic, source).await;
    }

    /// Отвечает на уже принятый запрос разрешения. Тест может отложить ответ до локального события.
    async fn reply_target(request: Socket, user: &str, topic: &str, source: &str) {
        let body = format!(
            r#"{{"uuid":"{CHAT}","private":true,"is_archived":false,"direct_user_uuid":"{BORIS}","notification_mode":"all_messages","project_id":"project","user_uuid":"{user}","default_topic_uuid":"{topic}","source_name":"{source}","encryption":false}}"#
        );
        Self::reply(request, "200 OK", None, &body).await;
    }

    /// Подтверждает явную тему канала и тот же открытый стрим для отправки.
    async fn allow_channel_target(&self, user: &str) {
        let request = self
            .request(user, &format!("/stream_topics/{TOPIC}"), None)
            .await;
        let topic = format!(
            r#"{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{user}","notification_mode":"default","is_done":false}}"#
        );
        Self::reply(request, "200 OK", None, &topic).await;
        let request = self.request(user, &format!("/streams/{CHAT}"), None).await;
        let channel = format!(
            r#"{{"uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{user}","private":false,"is_archived":false,"notification_mode":"all_messages","encryption":false,"source_name":"native"}}"#
        );
        Self::reply(request, "200 OK", None, &channel).await;
    }

    /// Отдаёт страницу, указанный маркер или сетевой статус.
    async fn reply(mut socket: Socket, status: &str, marker: Option<&str>, body: &str) {
        let header = marker.map_or_else(String::new, |marker| {
            format!("X-Pagination-Marker: {marker}\r\n")
        });
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n{header}\r\n{body}",
            body.len(),
        );
        // При закрытии подписки клиент уже мог отказаться от ответа.
        let _ = step(
            "ответ тестового HTTPS API",
            socket.write_all(response.as_bytes()),
        )
        .await;
    }
}

/// Ограничивает ожидание каждого шага и называет его при сбое.
async fn step<T>(name: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("не завершился шаг: {name}"))
}

/// Возвращает поколение указанного аккаунта в общем Auth.
fn generation(auth: &Auth, owner: &CoreOwnerContext) -> u64 {
    auth.snapshot()
        .into_iter()
        .find(|row| row.context == *owner)
        .unwrap()
        .generation
        .0
}

/// Создаёт серверную запись с одинаковыми UUID для разных владельцев.
fn message(id: &str, minute: &str, user: &str, author: &str, content: &str) -> String {
    format!(
        r#"{{"uuid":"{id}","stream_uuid":"{CHAT}","topic_uuid":"{TOPIC}","project_id":"project","user_uuid":"{user}","author_uuid":"{author}","created_at":"2026-01-01T12:{minute}:00Z","payload":{{"kind":"markdown","content":"{content}"}}}}"#
    )
}

/// Читает до нужного полного состояния, пропуская промежуточную загрузку.
async fn state(
    history: &MobileHistorySubscription,
    expected: MobileHistoryStatus,
    older: MobileHistoryOlder,
) -> MobileHistorySnapshot {
    step("ожидание состояния истории", async {
        loop {
            let new = history
                .next()
                .await
                .expect("история закрылась преждевременно");
            if new.status == expected && new.older == older {
                return new;
            }
        }
    })
    .await
}

/// Сверяет окно двух владельцев, перекрывающиеся и пустые страницы и повтор после сбоя.
#[tokio::test]
async fn scoped_history_extends_and_retries_without_duplicates() {
    let (api, auth, mobile) = Api::profile().await;
    let alice = sign_in(&auth, ALICE);
    let boris = sign_in(&auth, BORIS);
    let alice_generation = generation(&auth, &alice);
    let boris_generation = generation(&auth, &boris);
    assert!(matches!(
        mobile.open_direct_history(alice.clone().into(), alice_generation + 99, CHAT.into()),
        Err(MobileHistoryError::SessionUnavailable),
    ));
    assert!(matches!(
        mobile.open_direct_history(
            alice.clone().into(),
            alice_generation,
            "некорректный адрес".into()
        ),
        Err(MobileHistoryError::InvalidChat),
    ));

    let history = mobile
        .open_direct_history(alice.clone().into(), alice_generation, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let last = message(LAST, "03", ALICE, ALICE, "первая запись");
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{last}]")).await;
    let ready = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    assert!(ready.owner == OwnerContext::from(alice.clone()));
    assert_eq!(ready.generation, alice_generation);
    assert_eq!(ready.chat_id, CHAT);
    assert_eq!(ready.rows.len(), 1);
    assert!(ready.rows[0].direction == MobileHistoryDirection::Outgoing);
    assert_eq!(ready.rows[0].sent_at, "2026-01-01T12:03:00.000000Z");
    api.allow(ALICE).await;

    history.load_older().unwrap();
    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    Api::reply(older, "500 Internal Server Error", None, "null").await;
    let failed = state(
        &history,
        MobileHistoryStatus::Failed,
        MobileHistoryOlder::Available,
    )
    .await;
    assert!(failed.rows == ready.rows);
    history.retry().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    let first = message(FIRST, "02", ALICE, BORIS, "предыдущая запись");
    Api::reply(older, "200 OK", Some("end"), &format!("[{last},{first}]")).await;
    let extended = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    assert!(
        extended
            .rows
            .iter()
            .map(|row| row.id.as_str())
            .eq([FIRST, LAST])
    );
    assert!(extended.rows[0].direction == MobileHistoryDirection::Incoming);
    history.load_older().unwrap();
    let end = api.request(ALICE, "/messages/", Some("end")).await;
    Api::reply(end, "200 OK", None, "[]").await;
    let ended = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;
    assert!(ended.rows == extended.rows);

    let other = mobile
        .open_direct_history(boris.clone().into(), boris_generation, CHAT.into())
        .unwrap();
    api.allow(BORIS).await;
    let other_page = api.request(BORIS, "/messages/", None).await;
    Api::reply(other_page, "200 OK", None, "[]").await;
    let other_ready = state(&other, MobileHistoryStatus::Ready, MobileHistoryOlder::End).await;
    assert!(other_ready.owner == boris.into());
    assert!(other_ready.rows.is_empty());
}

/// Прямой отказ страницы очищает окно, даже когда метаданные чата могли бы дать доступ.
#[tokio::test]
async fn older_forbidden_clears_rows_without_checking_chat_again() {
    let (api, auth, mobile) = Api::profile().await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let row = message(LAST, "03", ALICE, ALICE, "доступная запись");
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{row}]")).await;
    let ready = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    assert_eq!(ready.rows.len(), 1);
    api.allow(ALICE).await;

    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    Api::reply(older, "403 Forbidden", None, "null").await;
    let revoked = tokio::select! {
        biased;
        () = api.allow(ALICE) => panic!("повторно запрошен доступ после 403 страницы"),
        snapshot = state(&history, MobileHistoryStatus::AccessLost, MobileHistoryOlder::End) => snapshot,
    };
    assert!(revoked.rows.is_empty());
    assert!(
        step("завершение истории после отказа", history.next())
            .await
            .is_none()
    );
}

/// Различает пропавший маркер и отзыв чата, отбрасывает запоздалый результат после выхода и close.
#[tokio::test]
async fn revoke_and_close_discard_history() {
    let (api, auth, mobile) = Api::profile().await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    let row = message(LAST, "03", ALICE, ALICE, "запись");
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{row}]")).await;
    state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    api.allow(ALICE).await;
    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    Api::reply(older, "404 Not Found", None, "null").await;
    api.allow(ALICE).await;
    let missing = state(
        &history,
        MobileHistoryStatus::Failed,
        MobileHistoryOlder::Available,
    )
    .await;
    assert_eq!(missing.rows.len(), 1);
    history.retry().unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{row}]")).await;
    state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    api.allow(ALICE).await;

    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    Api::reply(older, "404 Not Found", None, "null").await;
    let rejected = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    Api::reply(rejected, "403 Forbidden", None, "null").await;
    assert!(
        state(
            &history,
            MobileHistoryStatus::AccessLost,
            MobileHistoryOlder::End
        )
        .await
        .rows
        .is_empty()
    );

    let pending = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let late = api.request(ALICE, "/messages/", None).await;
    auth.logout(&alice.account_id).unwrap();
    assert!(
        state(
            &pending,
            MobileHistoryStatus::AccessLost,
            MobileHistoryOlder::End
        )
        .await
        .rows
        .is_empty()
    );
    Api::reply(late, "200 OK", None, &format!("[{row}]")).await;
    assert!(
        step("завершение подписки после выхода", pending.next())
            .await
            .is_none()
    );

    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let pending = mobile
        .open_direct_history(alice.into(), current, CHAT.into())
        .unwrap();
    let late = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    state(
        &pending,
        MobileHistoryStatus::Loading,
        MobileHistoryOlder::End,
    )
    .await;
    let (_, end) = tokio::join!(
        async {
            mobile.close();
            Api::reply(late, "403 Forbidden", None, "null").await;
        },
        step(
            "завершение ожидающего чтения при закрытии профиля",
            pending.next()
        ),
    );
    assert!(end.is_none());
}

/// Открывает только доступную точную тему, затем отзыв из журнала убирает ранее видимые строки.
#[tokio::test]
async fn topic_history_uses_exact_scope_and_loses_access_on_catalog_revocation() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(Some(PROJECT)).await;
    let attempt = auth
        .begin_login("demo.example", ALICE, "password", None)
        .unwrap();
    let owner = auth.complete_login(attempt.id, PROJECT).unwrap();
    let generation = generation(&auth, &owner);
    assert!(matches!(
        mobile.open_topic_history(owner.clone().into(), generation, CHAT.into(), "bad".into()),
        Err(MobileHistoryError::InvalidTopic)
    ));
    assert!(matches!(
        mobile.open_topic_history(owner.clone().into(), generation, CHAT.into(), TOPIC.into()),
        Err(MobileHistoryError::ConversationUnavailable)
    ));
    let folders = mobile
        .subscribe_to_folders(owner.clone().into(), generation)
        .unwrap();
    for _ in 0..2 {
        let (path, _, socket) = api.next_request(ALICE).await;
        let body = if path.ends_with("/streams/") {
            format!(
                r#"[{{"uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{ALICE}","name":"Канал","private":false,"is_archived":false}}]"#
            )
        } else {
            assert!(path.ends_with("/stream_topics/"));
            format!(
                r#"[{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{ALICE}","name":"Тема"}}]"#
            )
        };
        Api::reply(socket, "200 OK", None, &body).await;
    }
    step(
        "публикация активной темы в папках",
        async {
            while let Some(snapshot) = folders.next().await {
                if snapshot
                    .all_chats
                    .rows
                    .iter()
                    .any(|row| row.topics.iter().any(|topic| topic.id == TOPIC))
                {
                    return;
                }
            }
            panic!("подписка закончилась до публикации темы");
        },
    )
    .await;
    assert!(matches!(
        mobile.open_topic_history(owner.clone().into(), generation, CHAT.into(), FIRST.into()),
        Err(MobileHistoryError::ConversationUnavailable)
    ));
    let history = mobile
        .open_topic_history(owner.clone().into(), generation, CHAT.into(), TOPIC.into())
        .unwrap();
    let access = api
        .request(ALICE, &format!("/stream_topics/{TOPIC}"), None)
        .await;
    let topic = format!(
        r#"{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{ALICE}","notification_mode":"default"}}"#
    );
    Api::reply(access, "200 OK", None, &topic).await;
    let (path, query, socket) = api.next_request(ALICE).await;
    assert!(path.ends_with("/messages/"));
    assert!(
        query
            .split('&')
            .any(|pair| pair == format!("stream_uuid={CHAT}"))
    );
    assert!(
        query
            .split('&')
            .any(|pair| pair == format!("topic_uuid={TOPIC}"))
    );
    let row = message(FIRST, "02", ALICE, BORIS, "Точная тема").replace(
        r#""project_id":"project""#,
        &format!(r#""project_id":"{PROJECT}""#),
    );
    Api::reply(socket, "200 OK", None, &format!("[{row}]")).await;
    let ready = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;
    assert_eq!(ready.chat_id, CHAT);
    assert_eq!(ready.topic_id.as_deref(), Some(TOPIC));
    assert_eq!(ready.rows.len(), 1);
    assert_eq!(ready.rows[0].body, "Точная тема");

    api.allow_channel_target(ALICE).await;
    composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    let (queued, ()) = tokio::join!(
        history.send_text("Ответ в точной теме".into()),
        api.allow_channel_target(ALICE),
    );
    let exact = sync
        .outbox(&owner, SessionGeneration(generation), history.address.scope)
        .unwrap();
    assert_eq!(exact.len(), 1);
    assert_eq!(queued.unwrap(), exact[0].snapshot.public_id.to_string());
    assert_eq!(exact[0].snapshot.topic_id.to_string(), TOPIC);

    sync.apply(
        &owner,
        SessionGeneration(generation),
        SOURCE_ID,
        Event::HistoryChanged {
            cursor: Cursor {
                epoch_generation: "test".into(),
                epoch_version: 1,
            },
            change: HistoryChange::RemoveTopic(MessagePlacement {
                stream_id: CHAT.into(),
                topic_id: TOPIC.into(),
            }),
        },
    )
    .unwrap();
    let revoked = state(
        &history,
        MobileHistoryStatus::AccessLost,
        MobileHistoryOlder::End,
    )
    .await;
    assert_eq!(revoked.topic_id.as_deref(), Some(TOPIC));
    assert!(revoked.rows.is_empty());
    assert!(history.next().await.is_none());
}

/// Ждёт готовность редактора или нужную доставку в полном снимке.
async fn composer_state(
    history: &MobileHistorySubscription,
    accepted: impl Fn(&MobileHistorySnapshot) -> bool,
) -> MobileHistorySnapshot {
    step("ожидание состояния отправки", async {
        loop {
            let snapshot = history
                .next()
                .await
                .expect("подписка завершилась до обновления отправки");
            if accepted(&snapshot) {
                return snapshot;
            }
        }
    })
    .await
}

/// Постановка сохраняет точную тему и UUID, а два подтверждения оставляют одну строку.
#[tokio::test]
async fn send_text_validates_target_and_merges_duplicate_confirmation() {
    let (api, auth, mobile, sync, storage) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let boris = sign_in(&auth, BORIS);
    let current = generation(&auth, &alice);
    let boris_generation = generation(&auth, &boris);
    let generation = SessionGeneration(current);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let baseline = message(LAST, "03", ALICE, BORIS, "доступная запись");
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{baseline}]")).await;
    state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Available,
    )
    .await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;

    let (marker, ()) = tokio::join!(
        history.send_text(":::защищённый текст".into()),
        api.allow_target(ALICE, TOPIC, "native"),
    );
    assert_eq!(marker, Err(MobileHistoryError::InvalidMessage));
    let (changed_policy, ()) = tokio::join!(
        history.send_text("не менять разрешение первого нажатия".into()),
        api.allow_target(ALICE, TOPIC, "zulip"),
    );
    assert_eq!(changed_policy, Err(MobileHistoryError::ComposerUnavailable));
    let markdown = "  **точный текст**
";
    let (changed, ()) = tokio::join!(
        history.send_text(markdown.into()),
        api.allow_target(ALICE, FIRST, "zulip"),
    );
    assert_eq!(changed, Err(MobileHistoryError::ComposerUnavailable));
    assert!(
        sync.outbox(&alice, generation, history.address.scope)
            .unwrap()
            .is_empty()
    );

    // То же содержимое отправляется после отдельного нажатия в уже подтверждённую тему.
    let (queued, ()) = tokio::join!(
        history.send_text(markdown.into()),
        api.allow_target(ALICE, FIRST, "zulip"),
    );
    let id = queued.unwrap();
    let queue = sync
        .outbox(&alice, generation, history.address.scope)
        .unwrap();
    assert_eq!(queue.len(), 1);
    let prepared = &queue[0].snapshot;
    assert_eq!(prepared.public_id.to_string(), id);
    assert_eq!(prepared.stream_id.to_string(), CHAT);
    assert_eq!(prepared.topic_id.to_string(), FIRST);
    assert_eq!(prepared.body.markdown(), Some(markdown));
    assert!(
        sync.outbox(
            &boris,
            SessionGeneration(boris_generation),
            history.address.scope
        )
        .unwrap()
        .is_empty()
    );
    let waiting = composer_state(&history, |snapshot| {
        snapshot
            .rows
            .iter()
            .any(|row| row.delivery == MobileHistoryDelivery::Waiting)
    })
    .await;
    assert_eq!(waiting.rows.len(), 2);
    assert_eq!(waiting.rows[1].id, id);
    assert_eq!(waiting.rows[1].body, markdown);

    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    let loading_older = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::Loading,
    )
    .await;
    assert!(loading_older.rows == waiting.rows);
    assert!(loading_older.composer == MobileComposerAvailability::Ready);
    Api::reply(older, "200 OK", None, "[]").await;

    // Общий сетевой Runtime проверяет реальный POST и сверку в auth_lifecycle. Здесь его
    // действия на границе SQLite выполняет тест, чтобы точно задать порядок двух подтверждений.
    assert!(
        storage
            .claim_first_send(&alice, prepared.canonical_id)
            .unwrap()
            .is_some()
    );
    let body = MessageBody::Markdown(markdown.into());
    let metadata = HistoryMetadata {
        author_id: Some(ALICE.parse().unwrap()),
        created_at: HistoryTime::parse("2026-01-01T12:04:00Z").unwrap(),
        updated_at: None,
        native_source: Some(true),
    };
    let delivered = HistoryMessage {
        id: prepared.public_id,
        stream_id: prepared.stream_id,
        topic_id: prepared.topic_id,
        body: body.clone(),
        metadata: metadata.clone(),
        read: None,
        reactions: vec![],
        starred: None,
    };
    assert!(
        sync.confirm_http_send(&alice, generation, &delivered)
            .unwrap()
    );
    sync.apply(
        &alice,
        generation,
        SOURCE_ID,
        Event::MessageCreated {
            cursor: Cursor {
                epoch_generation: "test".into(),
                epoch_version: 1,
            },
            message: Message {
                id: id.clone(),
                body,
            },
            placement: Some(MessagePlacement {
                stream_id: CHAT.into(),
                topic_id: FIRST.into(),
            }),
            metadata: Some(metadata),
            read: None,
        },
    )
    .unwrap();
    let confirmed = composer_state(&history, |snapshot| {
        snapshot
            .rows
            .iter()
            .any(|row| row.id == id && row.delivery == MobileHistoryDelivery::Confirmed)
    })
    .await;
    assert_eq!(confirmed.rows.len(), 2);
    assert_eq!(confirmed.rows[1].id, id);
    assert_eq!(confirmed.rows[1].body, markdown);
    assert!(
        sync.outbox(&alice, generation, history.address.scope)
            .unwrap()
            .is_empty()
    );
}

/// Закрытие, отзыв входа или стрима во время проверки сохраняет очередь пустой.
#[tokio::test]
async fn send_text_discards_uncommitted_submissions_after_close_or_revocation() {
    for expected in [
        MobileHistoryError::Closed,
        MobileHistoryError::SessionUnavailable,
        MobileHistoryError::ConversationUnavailable,
    ] {
        let (api, auth, mobile, sync, storage) = Api::profile_for_project(None).await;
        let alice = sign_in(&auth, ALICE);
        let current = generation(&auth, &alice);
        let history = mobile
            .open_direct_history(alice.clone().into(), current, CHAT.into())
            .unwrap();
        api.allow(ALICE).await;
        let latest = api.request(ALICE, "/messages/", None).await;
        Api::reply(latest, "200 OK", None, "[]").await;
        api.allow_target(ALICE, TOPIC, "native").await;
        composer_state(&history, |snapshot| {
            snapshot.composer == MobileComposerAvailability::Ready
        })
        .await;
        let (error, ()) = tokio::join!(
            step(
                "отмена незаписанной отправки",
                history.send_text("отменённая отправка".into())
            ),
            async {
                let request = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
                match expected {
                    MobileHistoryError::Closed => history.close(),
                    MobileHistoryError::SessionUnavailable => {
                        auth.logout(&alice.account_id).unwrap()
                    }
                    MobileHistoryError::ConversationUnavailable => {
                        sync.apply(
                            &alice,
                            SessionGeneration(current),
                            SOURCE_ID,
                            Event::HistoryChanged {
                                cursor: Cursor {
                                    epoch_generation: "test".into(),
                                    epoch_version: 1,
                                },
                                change: HistoryChange::RemoveStream(CHAT.into()),
                            },
                        )
                        .unwrap();
                    }
                    _ => unreachable!(),
                }
                if expected != MobileHistoryError::Closed {
                    let revoked = composer_state(&history, |snapshot| {
                        snapshot.status == MobileHistoryStatus::AccessLost
                    })
                    .await;
                    assert!(revoked.rows.is_empty());
                }
                Api::reply(request, "403 Forbidden", None, "null").await;
            }
        );
        assert_eq!(error, Err(expected));
        assert!(storage.pending_sends(&alice).unwrap().is_empty());
        if expected != MobileHistoryError::SessionUnavailable {
            assert!(
                sync.outbox(&alice, SessionGeneration(current), history.address.scope)
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

/// Поздний REST 200 после отзыва темы не даёт разрешения на запись очереди Core.
#[tokio::test]
async fn late_plain_send_response_cannot_restore_revoked_topic() {
    let (api, auth, _, sync, storage) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = SessionGeneration(generation(&auth, &alice));
    let scope = HistoryScope {
        stream_id: CHAT.parse().unwrap(),
        topic_id: None,
    };
    let source =
        MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref())
            .unwrap();
    let (allowed, ()) = tokio::join!(
        source.resolve_current_plain_send(&sync, &alice, current, scope),
        async {
            let request = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
            sync.apply(
                &alice,
                current,
                SOURCE_ID,
                Event::HistoryChanged {
                    cursor: Cursor {
                        epoch_generation: "test".into(),
                        epoch_version: 1,
                    },
                    change: HistoryChange::RemoveTopic(MessagePlacement {
                        stream_id: CHAT.into(),
                        topic_id: TOPIC.into(),
                    }),
                },
            )
            .unwrap();
            Api::reply_target(request, ALICE, TOPIC, "native").await;
        },
    );
    assert!(matches!(
        allowed,
        Err(workspace_core::messenger::send::DirectSendError::AccessLost)
    ));
    assert!(storage.pending_sends(&alice).unwrap().is_empty());
}

/// Буквальный маркер проходит через подготовку Core только у подтверждённого внешнего провайдера.
#[tokio::test]
async fn send_text_accepts_literal_markers_for_external_markdown() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, "[]").await;
    api.allow_target(ALICE, TOPIC, "zulip").await;
    composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    let markdown = "Обычный текст ::: внешнего провайдера";
    let (queued, ()) = tokio::join!(
        history.send_text(markdown.into()),
        api.allow_target(ALICE, TOPIC, "zulip"),
    );
    let stored = sync
        .outbox(&alice, SessionGeneration(current), history.address.scope)
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].snapshot.body.markdown(), Some(markdown));
    assert_eq!(queued.unwrap(), stored[0].snapshot.public_id.to_string());
}

/// Личка переключает реакцию только для строки окна и обновляет её подтверждённый счётчик.
#[tokio::test]
async fn message_actions_follow_confirmed_direct_history() {
    let (api, auth, mobile) = Api::profile().await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    // Тема самого сообщения в личке отличается от темы новой отправки.
    let own = message(LAST, "03", ALICE, ALICE, "исходное сообщение")
        .replace(TOPIC, FIRST)
        .replacen('{', r#"{"source_name":"native","#, 1);
    let incoming = message(FIRST, "02", ALICE, BORIS, "другое сообщение").replacen(
        '{',
        r#"{"source_name":"native","#,
        1,
    );
    Api::reply(
        latest,
        "200 OK",
        Some("prev"),
        &format!("[{own},{incoming}]"),
    )
    .await;
    api.allow_target(ALICE, TOPIC, "native").await;
    let ready = composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Ready
    })
    .await;
    assert!(!ready.rows[0].editable);
    assert!(ready.rows[1].editable);
    assert_eq!(ready.rows[1].updated_at, None);
    assert_eq!(
        history
            .edit_text(
                LAST.into(),
                "устаревший текст".into(),
                None,
                "правка".into()
            )
            .await,
        Err(MobileHistoryError::StaleMessage)
    );
    assert_eq!(
        history
            .edit_text(
                FIRST.into(),
                "другое сообщение".into(),
                None,
                "правка".into()
            )
            .await,
        Err(MobileHistoryError::EditUnavailable)
    );
    assert!(matches!(
        history.toggle_reaction(TOPIC.into(), "👍".into()).await,
        Err(MobileHistoryError::MessageUnavailable)
    ));

    let reaction_id = "00000000-0000-0000-0000-000000000005";
    let confirmed = format!(
        r#"{{"uuid":"{reaction_id}","project_id":"project","message_uuid":"{LAST}","user_uuid":"{ALICE}","emoji_name":"thumbs_up"}}"#
    );
    let collection = "/message_reactions/";
    let (added, ()) = tokio::join!(history.toggle_reaction(LAST.into(), "👍".into()), async {
        let resource = api.request(ALICE, &format!("/messages/{LAST}"), None).await;
        Api::reply(resource, "200 OK", None, &own).await;
        let (path, filters, lookup) = api.next_request(ALICE).await;
        assert!(path.ends_with(collection) && filters.contains(&format!("message_uuid={LAST}")));
        Api::reply(lookup, "200 OK", None, "[]").await;
        let add = api.request(ALICE, collection, None).await;
        Api::reply(add, "201 Created", None, &confirmed).await;
    });
    assert!(matches!(added, Ok(MobileReactionToggle::Added)));
    let selected = composer_state(&history, |shot| {
        shot.rows[1]
            .reactions
            .iter()
            .any(|reaction| reaction.is_own)
    })
    .await;
    assert_eq!(selected.rows[1].reactions[0].count, 1);
    assert_eq!(selected.rows[1].reactions[0].emoji, "thumbs_up");

    let (removed, ()) = tokio::join!(
        history.toggle_reaction(LAST.into(), "thumbs_up".into()),
        async {
            let resource = api.request(ALICE, &format!("/messages/{LAST}"), None).await;
            Api::reply(resource, "200 OK", None, &own).await;
            let lookup = api.request(ALICE, collection, None).await;
            Api::reply(lookup, "200 OK", None, &format!("[{confirmed}]")).await;
            let delete = api
                .request(ALICE, &format!("{collection}{reaction_id}"), None)
                .await;
            Api::reply(delete, "204 No Content", None, "").await;
        }
    );
    assert!(matches!(removed, Ok(MobileReactionToggle::Removed)));
    composer_state(&history, |shot| shot.rows[1].reactions.is_empty()).await;
    history.close();
    assert!(matches!(
        history.toggle_reaction(LAST.into(), "👍".into()).await,
        Err(MobileHistoryError::Closed)
    ));
}
