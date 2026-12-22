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
        Self::profile_with_executor(project, cache, false).await
    }

    /// Позволяет тесту явно предоставить runtime без запуска фонового каталога.
    async fn profile_with_executor(
        project: Option<&'static str>,
        cache: Option<&std::path::Path>,
        test_executor: bool,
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
            ProfileRuntime::start(
                auth.clone(),
                source.catalog(storage.clone()),
                realtime,
                None,
            )
            .unwrap()
        });
        let services = HistoryServices {
            encryption: std::sync::Arc::new(
                workspace_core::messenger::encryption::MessageEncryption::new(std::sync::Arc::new(
                    workspace_core::messenger::encryption::store::StoredChatKeys::new(
                        workspace_core::messenger::encryption::store::MemoryChatKeyRecords::default(
                        ),
                    ),
                )),
            ),
            device_id: uuid::Uuid::new_v4(),
            read_executor: runtime
                .as_ref()
                .map(|worker| worker.executor.clone())
                .or_else(|| test_executor.then(tokio::runtime::Handle::current)),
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

    /// Подтверждает страницу после точного UUID нового края текущего окна.
    async fn newer(&self, user: &str, marker: &str) -> Socket {
        let (path, query, socket) = self.next_request(user).await;
        assert!(path.ends_with("/messages/"));
        assert!(query.contains(&format!("stream_uuid={CHAT}")));
        assert!(query.contains("sort_dir=asc"));
        assert!(
            query
                .split('&')
                .any(|part| part == format!("page_marker={marker}"))
        );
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

/// Сверяет хвост после фонового сообщения и сохраняет старые страницы и подписку.
#[tokio::test]
async fn foreground_history_catches_up_in_place_and_retries_without_duplicates() {
    const REPLY: &str = "00000000-0000-0000-0000-000000000005";
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let boris = sign_in(&auth, BORIS);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    let first = message(FIRST, "02", ALICE, BORIS, "ранняя запись");
    let last = message(LAST, "03", ALICE, ALICE, "до фона");
    let reply = message(REPLY, "04", ALICE, BORIS, "ответ из фона");
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{last}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    history.load_older().unwrap();
    let older = api.request(ALICE, "/messages/", Some("prev")).await;
    Api::reply(older, "200 OK", None, &format!("[{first}]")).await;
    let previous = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;

    // Изменение за подтверждённым хвостом продвигает курсор, но не делает окно непрерывным.
    sync.apply(
        &alice,
        SessionGeneration(current),
        SOURCE_ID,
        Event::MessageCreated {
            cursor: Cursor {
                epoch_generation: "test".into(),
                epoch_version: 1,
            },
            message: Message {
                id: REPLY.into(),
                body: MessageBody::Markdown("ответ из фона".into()),
            },
            placement: Some(MessagePlacement {
                stream_id: CHAT.into(),
                topic_id: TOPIC.into(),
            }),
            metadata: Some(HistoryMetadata {
                author_id: Some(BORIS.parse().unwrap()),
                created_at: HistoryTime::parse("2026-01-01T12:04:00Z").unwrap(),
                updated_at: None,
                native_source: Some(true),
            }),
            read: None,
        },
    )
    .unwrap();
    api.allow(ALICE).await;
    let newer = api.newer(ALICE, LAST).await;
    Api::reply(newer, "500 Internal Server Error", None, "null").await;
    let failed = state(
        &history,
        MobileHistoryStatus::Failed,
        MobileHistoryOlder::End,
    )
    .await;
    assert!(failed.rows == previous.rows);
    assert!(failed.composer == MobileComposerAvailability::Ready);
    history.retry().unwrap();

    api.allow(ALICE).await;
    let newer = api.newer(ALICE, LAST).await;
    // К моменту первого ответа REST ещё не увидел событие, записанное выше.
    Api::reply(newer, "200 OK", None, "[]").await;
    let stale = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;
    assert!(stale.rows == previous.rows);

    // Без нового события короткий повтор должен найти именно известное сообщение.
    api.allow(ALICE).await;
    let newer = api.newer(ALICE, LAST).await;
    Api::reply(newer, "200 OK", None, &format!("[{reply}]")).await;
    let caught_up = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;
    assert!(
        caught_up
            .rows
            .iter()
            .map(|row| row.id.as_str())
            .eq([FIRST, LAST, REPLY])
    );

    // Чужой аккаунт и прежнее поколение не запускают запрос у этого окна.
    history.resume_for(&boris, SessionGeneration(generation(&auth, &boris)));
    history.resume_for(&alice, SessionGeneration(current + 1));
    assert!(
        timeout(Duration::from_millis(100), api.listener.accept())
            .await
            .is_err()
    );

    // Неизменившийся итог не должен публиковаться как новая история.
    let saved_windows = || {
        sync.history_windows(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .len()
    };
    let before = saved_windows();
    history.resume_for(&alice, SessionGeneration(current));
    api.allow(ALICE).await;
    let newer = api.newer(ALICE, REPLY).await;
    Api::reply(newer, "200 OK", None, "[]").await;
    assert!(
        timeout(Duration::from_millis(100), history.next())
            .await
            .is_err()
    );
    assert!(history.snapshots.borrow().rows == caught_up.rows);
    assert_eq!(saved_windows(), before);

    // Ни одна опора не сохранилась. Старый снимок остаётся видимым до ответа хвоста.
    history.resume_for(&alice, SessionGeneration(current));
    api.allow(ALICE).await;
    for marker in [REPLY, LAST] {
        let deleted = api.newer(ALICE, marker).await;
        Api::reply(deleted, "404 Not Found", None, "null").await;
    }
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    assert!(history.snapshots.borrow().rows == caught_up.rows);
    assert!(history.snapshots.borrow().composer == MobileComposerAvailability::Ready);
    Api::reply(latest, "200 OK", None, &format!("[{first}]")).await;
    let recovered = state(
        &history,
        MobileHistoryStatus::Ready,
        MobileHistoryOlder::End,
    )
    .await;
    assert_eq!(recovered.rows.len(), 1);
    assert_eq!(recovered.rows[0].id, FIRST);
    assert!(recovered.composer == MobileComposerAvailability::Ready);
}

/// Пропущенное создание запускает сверку, а пропущенный отзыв закрывает историю.
#[tokio::test]
async fn lagged_history_rechecks_dirty_edge_and_fails_closed_after_revocation() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let generation = SessionGeneration(current);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    let first = message(FIRST, "02", ALICE, BORIS, "первая запись");
    let last = message(LAST, "03", ALICE, BORIS, "запись из пропущенного события");
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, &format!("[{first}]")).await;
    let target = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;

    let cursor = |epoch_version| Cursor {
        epoch_generation: "test".into(),
        epoch_version,
    };
    let apply = |event| sync.apply(&alice, generation, SOURCE_ID, event).unwrap();
    let flood = |versions| {
        for version in versions {
            apply(Event::HistoryRead {
                cursor: cursor(version),
                flags: Vec::new(),
                scope: None,
                revalidate: false,
            });
        }
    };
    // Пока проверка редактора держит загрузчик, событие вытесняется из буфера.
    apply(Event::MessageCreated {
        cursor: cursor(1),
        message: Message {
            id: LAST.into(),
            body: MessageBody::Markdown("запись из пропущенного события".into()),
        },
        placement: Some(MessagePlacement {
            stream_id: CHAT.into(),
            topic_id: TOPIC.into(),
        }),
        metadata: Some(HistoryMetadata {
            author_id: Some(BORIS.parse().unwrap()),
            created_at: HistoryTime::parse("2026-01-01T12:03:00Z").unwrap(),
            updated_at: None,
            native_source: Some(true),
        }),
        read: None,
    });
    let observed_access = sync.subscribe();
    flood(2..140);
    assert!(
        timeout(
            Duration::from_millis(100),
            Worker::wait_for_revocation(&history.address, Some(&sync), observed_access),
        )
        .await
        .is_err()
    );
    Api::reply_target(target, ALICE, TOPIC, "native").await;
    api.allow(ALICE).await;
    let newer = api.newer(ALICE, FIRST).await;
    Api::reply(newer, "200 OK", None, &format!("[{last}]")).await;
    let fresh = composer_state(&history, |snapshot| snapshot.rows.len() == 2).await;
    assert_eq!(fresh.rows[1].id, LAST);
    assert!(
        timeout(Duration::from_millis(350), api.listener.accept())
            .await
            .is_err()
    );

    let missed_revocation = sync.subscribe();
    apply(Event::HistoryChanged {
        cursor: cursor(140),
        change: HistoryChange::RemoveStream(CHAT.into()),
    });
    flood(141..280);
    step(
        "отзыв, вытесненный из журнала",
        Worker::wait_for_revocation(&history.address, Some(&sync), missed_revocation),
    )
    .await;
    let lost = state(
        &history,
        MobileHistoryStatus::AccessLost,
        MobileHistoryOlder::End,
    )
    .await;
    assert!(lost.rows.is_empty());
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

/// Старый выход не отзывает защищённую активацию повторного входа.
#[tokio::test]
async fn stale_logout_preserves_new_protected_activation() {
    let directory = tempfile::tempdir().unwrap();
    let accounts = workspace_core::auth::JsonAccountStore::open(directory.path()).unwrap();
    let auth = Auth::new(
        Arc::new(crate::session::tests::TestIam::default()),
        Arc::new(accounts),
        Arc::new(crate::login_storage::LoginStorage::default()),
    );
    let (_, _, fixture) = Api::profile().await;
    let (_, services) = fixture.direct_chat_services().unwrap();
    let mobile = MobileAuth::with_profile(auth.clone(), None, Some(services.clone()));
    let owner = sign_in(&auth, ALICE);
    let old = generation(&auth, &owner);
    mobile
        .save_preferred_account(owner.clone().into(), old)
        .unwrap();
    auth.logout_generation(&owner, SessionGeneration(old))
        .unwrap();

    let current_owner = sign_in(&auth, ALICE);
    let current = generation(&auth, &current_owner);
    assert_ne!(old, current);
    mobile
        .save_preferred_account(current_owner.clone().into(), current)
        .unwrap();
    let (_, services) = mobile.direct_chat_services().unwrap();
    let activation = services.encryption.current_activation().unwrap();

    assert_eq!(
        mobile.logout(owner.into(), old).await,
        Err(crate::session::SessionError::SessionUnavailable)
    );
    assert!(services.encryption.is_active(&activation));

    mobile.logout(current_owner.into(), current).await.unwrap();
    assert!(!services.encryption.is_active(&activation));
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
        api.allow_target(ALICE, FIRST, "native"),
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
        api.allow_target(ALICE, FIRST, "native"),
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

/// Цитата проходит перепроверку оригинала. Отказ не удаляет ответ из черновика.
#[tokio::test]
async fn reply_draft_queues_only_after_original_is_verified_in_the_same_topic() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    let original = message(FIRST, "02", ALICE, BORIS, "Оригинал");
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, &format!("[{original}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    let ready = composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    assert_eq!(ready.reply_topic.as_deref(), Some(TOPIC));

    assert!(matches!(
        history.save_composer_draft("Ответ".into(), None, Some(LAST.into())),
        Err(MobileHistoryError::MessageUnavailable)
    ));
    history
        .save_composer_draft("Ответ".into(), None, Some(FIRST.into()))
        .unwrap();
    let draft = history.read_text_draft().unwrap().unwrap();
    assert_eq!(draft.reply_source.as_deref(), Some(FIRST));
    let wrong = original.replace(TOPIC, LAST);
    let (rejected, ()) = tokio::join!(
        history.send_composer_draft(draft.markdown, Some(draft.version), Some(FIRST.into())),
        async {
            api.allow_target(ALICE, TOPIC, "native").await;
            let source = api
                .request(ALICE, &format!("/messages/{FIRST}"), None)
                .await;
            Api::reply(source, "200 OK", None, &wrong).await;
        },
    );
    assert_eq!(rejected, Err(MobileHistoryError::MessageUnavailable));
    let draft = history.read_text_draft().unwrap().unwrap();
    assert_eq!(draft.markdown, "Ответ");

    let (queued, ()) = tokio::join!(
        history.send_composer_draft(draft.markdown, Some(draft.version), Some(FIRST.into())),
        async {
            api.allow_target(ALICE, TOPIC, "native").await;
            let source = api
                .request(ALICE, &format!("/messages/{FIRST}"), None)
                .await;
            Api::reply(source, "200 OK", None, &original).await;
            let access = api
                .request(ALICE, &format!("/stream_topics/{TOPIC}"), None)
                .await;
            let topic = format!(
                r#"{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"project","user_uuid":"{ALICE}","notification_mode":"default","is_done":false}}"#
            );
            Api::reply(access, "200 OK", None, &topic).await;
        },
    );
    let queued = queued.unwrap();
    let outbox = sync
        .outbox(&alice, SessionGeneration(current), history.address.scope)
        .unwrap();
    let message = outbox
        .iter()
        .find(|row| row.snapshot.public_id.to_string() == queued)
        .unwrap();
    assert_eq!(
        message.snapshot.body.markdown(),
        Some(format!("[Participant](urn:quote:{FIRST})\n\nОтвет").as_str())
    );
    let draft = history.read_text_draft().unwrap().unwrap();
    assert_eq!(draft.markdown, "");
    assert!(draft.reply_source.is_none());
}

/// У получателя оригинал ищется по теме входящего ответа, а не по теме его редактора.
#[tokio::test]
async fn received_quote_opens_original_in_actual_topic() {
    let (api, auth, mobile) = Api::profile().await;
    let boris = sign_in(&auth, BORIS);
    let history = mobile
        .open_direct_history(boris.clone().into(), generation(&auth, &boris), CHAT.into())
        .unwrap();
    let original = message(FIRST, "02", BORIS, BORIS, "Оригинал получателя");
    let received = message(
        LAST,
        "03",
        BORIS,
        ALICE,
        &format!("[Автор](urn:quote:{FIRST})\\n\\nОтвет"),
    );
    api.allow(BORIS).await;
    let latest = api.request(BORIS, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, &format!("[{original},{received}]")).await;
    let other_topic = "00000000-0000-0000-0000-000000000022";
    api.allow_target(BORIS, other_topic, "native").await;
    let ready = composer_state(&history, |snapshot| {
        snapshot.composer == MobileComposerAvailability::Ready
    })
    .await;
    assert_eq!(ready.reply_topic.as_deref(), Some(other_topic));
    let quoted = ready
        .rows
        .iter()
        .find(|row| row.id == LAST)
        .unwrap()
        .quote
        .as_ref()
        .unwrap();
    assert_eq!(quoted.source_id, FIRST);
    assert_eq!(quoted.answer, "Ответ");

    let source = step(
        "открытие оригинала из окна получателя",
        history.open_quote_source(FIRST.into(), Some(LAST.into())),
    )
    .await
    .unwrap();
    assert_eq!(source.id, FIRST);
    assert_eq!(source.body, "Оригинал получателя");
    assert!(matches!(source.direction, MobileHistoryDirection::Outgoing));

    let fake_source = "00000000-0000-0000-0000-000000000011";
    let rejected = step(
        "отказ в открытии другого источника",
        history.open_quote_source(fake_source.into(), Some(LAST.into())),
    )
    .await;
    assert!(matches!(
        rejected,
        Err(MobileHistoryError::MessageUnavailable)
    ));
}

/// Старый внешний чат остаётся доступен для чтения, но отправка отключена.
#[tokio::test]
async fn send_text_rejects_retired_external_stream() {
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
        snapshot.composer == MobileComposerAvailability::Unavailable
    })
    .await;
    assert_eq!(
        history.send_text("Обычный текст".into()).await,
        Err(MobileHistoryError::ComposerUnavailable)
    );
    assert!(
        sync.outbox(&alice, SessionGeneration(current), history.address.scope)
            .unwrap()
            .is_empty()
    );
}

/// Внешняя отметка первого непрочитанного снимает разрыв без повторного отчёта Swift.
#[tokio::test]
async fn read_retries_same_visible_rows_after_earlier_message_is_read() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let (_, mut services) = mobile.direct_chat_services().unwrap();
    services.read_executor = Some(tokio::runtime::Handle::current());
    let history = MobileHistorySubscription::open(
        &auth,
        services,
        alice.clone(),
        SessionGeneration(current),
        CHAT,
        None,
        None,
    )
    .unwrap();
    let first = message(FIRST, "02", ALICE, BORIS, "вне кадра").replacen(
        '{',
        r#"{"source_name":"native","read":false,"#,
        1,
    );
    let last = message(LAST, "03", ALICE, BORIS, "в кадре").replacen(
        '{',
        r#"{"source_name":"native","read":false,"#,
        1,
    );
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, &format!("[{last},{first}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Ready && shot.rows.iter().all(|row| row.unread)
    })
    .await;

    history.report_visible_rows(Some(vec![LAST.into()]));
    for (unread_page, change) in [
        (format!("[{first},{last}]"), true),
        (format!("[{last}]"), false),
    ] {
        for _ in 0..2 {
            let (path, query, request) = api.next_request(ALICE).await;
            if path.ends_with("/messages/") {
                assert!(query.contains("read=false"));
                assert!(query.contains(&format!("topic_uuid={TOPIC}")));
                if change {
                    // Событие приходит, пока первая заявка ещё проверяет устаревший префикс.
                    sync.apply(
                        &alice,
                        SessionGeneration(current),
                        SOURCE_ID,
                        Event::HistoryRead {
                            cursor: Cursor {
                                epoch_generation: "read-test".into(),
                                epoch_version: 1,
                            },
                            flags: vec![(FIRST.parse().unwrap(), true)],
                            scope: Some(HistoryScope {
                                stream_id: CHAT.parse().unwrap(),
                                topic_id: Some(TOPIC.parse().unwrap()),
                            }),
                            revalidate: false,
                        },
                    )
                    .unwrap();
                }
                Api::reply(request, "200 OK", None, &unread_page).await;
            } else {
                assert!(path.ends_with(&format!("/streams/{CHAT}")));
                Api::reply_target(request, ALICE, TOPIC, "native").await;
            }
        }
    }

    let read = last.replace(r#""read":false"#, r#""read":true"#);
    let result = api
        .request(
            ALICE,
            &format!("/messages/{LAST}/actions/read_up_to/invoke"),
            None,
        )
        .await;
    Api::reply(result, "200 OK", None, &read).await;
    let confirmed = composer_state(&history, |shot| shot.rows.iter().all(|row| !row.unread)).await;
    assert_eq!(confirmed.rows.len(), 2);
}

/// Неудачная сверка повторяется при восстановлении связи даже с пустым видимым кадром.
#[tokio::test]
async fn read_revalidation_recovers_on_ready_without_scroll() {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let unread = message(LAST, "03", ALICE, BORIS, "непрочитано").replacen(
        '{',
        r#"{"source_name":"native","read":false,"#,
        1,
    );
    Api::reply(latest, "200 OK", None, &format!("[{unread}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Ready && shot.rows[0].unread
    })
    .await;

    let cursor = Cursor {
        epoch_generation: "read-test".into(),
        epoch_version: 1,
    };
    let scope = HistoryScope {
        stream_id: CHAT.parse().unwrap(),
        topic_id: Some(TOPIC.parse().unwrap()),
    };
    history.report_visible_rows(Some(Vec::new()));
    sync.apply(
        &alice,
        SessionGeneration(current),
        SOURCE_ID,
        Event::HistoryRead {
            cursor: cursor.clone(),
            flags: Vec::new(),
            scope: Some(scope),
            revalidate: true,
        },
    )
    .unwrap();
    let (path, query, failed) = api.next_request(ALICE).await;
    assert!(path.ends_with("/messages/"));
    assert!(query.contains(&format!("topic_uuid={TOPIC}")));
    assert!(query.contains("sort_dir=asc"));
    Api::reply(failed, "500 Internal Server Error", None, "{}").await;
    assert!(
        timeout(Duration::from_millis(150), api.listener.accept())
            .await
            .is_err(),
        "сверка повторилась без сигнала восстановления"
    );

    sync.apply(
        &alice,
        SessionGeneration(current),
        SOURCE_ID,
        Event::SourceReady(cursor),
    )
    .unwrap();
    let (retry_path, retry_query, retry) = api.next_request(ALICE).await;
    assert_eq!((retry_path, retry_query), (path, query));
    let read = unread.replace(r#""read":false"#, r#""read":true"#);
    Api::reply(retry, "200 OK", None, &format!("[{read}]")).await;
    composer_state(&history, |shot| !shot.rows[0].unread).await;
    assert!(
        timeout(Duration::from_millis(150), api.listener.accept())
            .await
            .is_err()
    );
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

/// Хранит новый ввод при принятии прежней версии и изолирует одинаковые UUID чата.
#[tokio::test]
async fn text_draft_survives_reopen_account_switch_and_older_send() {
    let (api, auth, mobile, sync, storage) = Api::profile_for_project(None).await;
    let alice = sign_in(&auth, ALICE);
    let boris = sign_in(&auth, BORIS);
    let alice_generation = generation(&auth, &alice);
    let boris_generation = generation(&auth, &boris);
    let open = |owner: CoreOwnerContext, generation, user| {
        let api = &api;
        let mobile = &mobile;
        async move {
            let history = mobile
                .open_direct_history(owner.into(), generation, CHAT.into())
                .unwrap();
            api.allow(user).await;
            let latest = api.request(user, "/messages/", None).await;
            Api::reply(latest, "200 OK", None, "[]").await;
            api.allow_target(user, TOPIC, "native").await;
            composer_state(&history, |snapshot| {
                snapshot.composer == MobileComposerAvailability::Ready
            })
            .await;
            history
        }
    };
    let history = open(alice.clone(), alice_generation, ALICE).await;
    assert!(history.read_text_draft().unwrap().is_none());
    let first = history.save_text_draft("Alice".into(), None).unwrap();
    let version = MobileTextDraftVersion {
        id: first.id.clone(),
        version: first.version,
    };
    let (queued, ()) = tokio::join!(
        history.send_text_draft("Alice".into(), Some(first)),
        async {
            let stream = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
            history
                .save_text_draft("Next from Alice".into(), Some(version))
                .unwrap();
            Api::reply_target(stream, ALICE, TOPIC, "native").await;
        }
    );
    queued.unwrap();
    history.close();
    assert!(matches!(
        history.save_text_draft("late".into(), None),
        Err(MobileHistoryError::Closed)
    ));

    let other = open(boris.clone(), boris_generation, BORIS).await;
    assert!(other.read_text_draft().unwrap().is_none());
    other.save_text_draft("Boris".into(), None).unwrap();
    other.close();

    let reopened = open(alice.clone(), alice_generation, ALICE).await;
    let restored = reopened.read_text_draft().unwrap().unwrap();
    assert_eq!(restored.markdown, "Next from Alice");
    let (queued, ()) = tokio::join!(
        reopened.send_text_draft(restored.markdown, Some(restored.version)),
        api.allow_target(ALICE, TOPIC, "native"),
    );
    queued.unwrap();
    reopened.close();
    let reopened = open(alice.clone(), alice_generation, ALICE).await;
    assert_eq!(reopened.read_text_draft().unwrap().unwrap().markdown, "");
    assert_eq!(storage.pending_sends(&alice).unwrap().len(), 2);
    assert!(storage.pending_sends(&boris).unwrap().is_empty());

    // Полный контекст цитаты остаётся в записи Desktop, даже когда iOS пишет новый текст.
    let scope = workspace_core::storage::DraftScope {
        stream_id: CHAT.parse().unwrap(),
        topic_id: TOPIC.parse().unwrap(),
    };
    let access = storage.prepare_draft_access(&alice, scope).unwrap();
    reopened.save_text_draft("Separate".into(), None).unwrap();
    let rich = workspace_core::storage::PlaintextDraft {
        id: Uuid::new_v4(),
        version: 1,
        markdown: "Desktop".into(),
        replies: Some(workspace_core::storage::DraftReplies {
            active: Uuid::new_v4(),
            tabs: vec![],
        }),
    };
    sync.save_draft(&alice, SessionGeneration(alice_generation), &access, &rich)
        .unwrap();
    assert_eq!(
        reopened.read_text_draft().unwrap().unwrap().markdown,
        "Separate"
    );
    assert!(
        storage
            .read_plaintext_draft(&access, Some(rich.id))
            .unwrap()
            == Some(rich)
    );
}

/// Смена темы лички сохраняет обе версии и требует нового подтверждения отправки.
#[tokio::test]
async fn text_draft_rebinds_direct_destination_without_consuming_other_scope() {
    let (api, auth, mobile, _, storage) = Api::profile_for_project(None).await;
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

    let old = history
        .save_text_draft("Исходный текст".into(), None)
        .unwrap();
    let next = history
        .save_text_draft(
            "Параллельная правка".into(),
            Some(MobileTextDraftVersion {
                id: old.id.clone(),
                version: old.version,
            }),
        )
        .unwrap();
    let recovered = history
        .save_text_draft("Моя правка".into(), Some(old))
        .unwrap();
    assert_ne!(recovered.id, next.id);

    let new_topic = "00000000-0000-0000-0000-000000000022";
    let (first, ()) = tokio::join!(
        history.send_text_draft(
            "Моя правка".into(),
            Some(MobileTextDraftVersion {
                id: recovered.id.clone(),
                version: recovered.version,
            }),
        ),
        api.allow_target(ALICE, new_topic, "native"),
    );
    assert_eq!(first, Err(MobileHistoryError::DraftDestinationChanged));
    assert!(storage.pending_sends(&alice).unwrap().is_empty());
    let rebound = history
        .save_text_draft("Моя правка".into(), Some(recovered))
        .unwrap();

    let (sent, ()) = tokio::join!(
        history.send_text_draft("Моя правка".into(), Some(rebound)),
        api.allow_target(ALICE, new_topic, "native"),
    );
    sent.unwrap();
    let queued = storage.pending_sends(&alice).unwrap();
    assert_eq!(queued[0].topic_id.to_string(), new_topic);
    assert_eq!(history.read_text_draft().unwrap().unwrap().markdown, "");

    let old_access = storage
        .prepare_draft_access(
            &alice,
            workspace_core::storage::DraftScope {
                stream_id: CHAT.parse().unwrap(),
                topic_id: TOPIC.parse().unwrap(),
            },
        )
        .unwrap();
    let concurrent = storage
        .read_plaintext_draft(&old_access, Some(next.id.parse().unwrap()))
        .unwrap()
        .unwrap();
    assert_eq!(concurrent.markdown, "Параллельная правка");
}

/// Открывает профиль с подтверждённым каталогом для проверки условий удаления.
async fn deletion_fixture(
    archived: bool,
    source: &str,
) -> (Api, Auth, MobileAuth, Arc<CoreSync>, CoreOwnerContext) {
    let (api, auth, mobile, sync, _) = Api::profile_for_project(Some(PROJECT)).await;
    let attempt = auth
        .begin_login("demo.example", ALICE, "password", None)
        .unwrap();
    let owner = auth.complete_login(attempt.id, PROJECT).unwrap();
    let catalog = mobile
        .subscribe_to_chat_list(owner.clone().into(), generation(&auth, &owner))
        .unwrap();
    for _ in 0..2 {
        let (path, _, socket) = api.next_request(ALICE).await;
        let body = if path.ends_with("/streams/") {
            format!("[{}]", deletion_stream(archived, source))
        } else {
            assert!(path.ends_with("/stream_topics/"));
            "[]".into()
        };
        Api::reply(socket, "200 OK", None, &body).await;
    }
    if !archived {
        let users = api.request(ALICE, "/users/", None).await;
        Api::reply(users, "200 OK", None, "[]").await;
    }
    step(
        "подтверждение каталога удаления",
        async {
            while let Some(snapshot) = catalog.next().await {
                if snapshot.status == crate::catalog::MobileChatListStatus::Ready {
                    return;
                }
            }
            panic!("каталог закрылся до публикации");
        },
    )
    .await;
    (api, auth, mobile, sync, owner)
}

/// Возвращает метаданные лички, которые подтверждает каталог и проверка доступа.
fn deletion_stream(archived: bool, source: &str) -> String {
    format!(
        r#"{{"uuid":"{CHAT}","private":true,"is_archived":{archived},"direct_user_uuid":"{BORIS}","name":"Личка","notification_mode":"all_messages","project_id":"{PROJECT}","user_uuid":"{ALICE}","default_topic_uuid":"{TOPIC}","source_name":"{source}","encryption":false}}"#
    )
}

/// Подтверждает доступ к личке или возвращает её текущее назначение.
async fn allow_deletion_stream(api: &Api, archived: bool, source: &str) {
    let stream = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    Api::reply(stream, "200 OK", None, &deletion_stream(archived, source)).await;
}

/// Создаёт нативную строку в проекте, владельца которого проверяет каталог.
fn deletion_message(id: &str, minute: &str, author: &str, content: &str) -> String {
    message(id, minute, ALICE, author, content)
        .replace(
            r#""project_id":"project""#,
            &format!(r#""project_id":"{PROJECT}""#),
        )
        .replacen('{', r#"{"source_name":"native","#, 1)
}

/// В архиве и внешней личке нативная строка не даёт меню или сетевую команду удаления.
#[tokio::test]
async fn deletion_requires_active_native_conversation() {
    for (archived, source) in [(true, "native"), (false, "zulip")] {
        let (api, auth, mobile, _, owner) = deletion_fixture(archived, source).await;
        let history = mobile
            .open_direct_history(owner.clone().into(), generation(&auth, &owner), CHAT.into())
            .unwrap();
        allow_deletion_stream(&api, archived, source).await;
        let latest = api.request(ALICE, "/messages/", None).await;
        let own = deletion_message(LAST, "03", ALICE, "своё сообщение");
        Api::reply(latest, "200 OK", None, &format!("[{own}]")).await;
        allow_deletion_stream(&api, archived, source).await;
        let ready = composer_state(&history, |shot| {
            shot.status == MobileHistoryStatus::Ready
                && shot.composer != MobileComposerAvailability::Checking
        })
        .await;
        assert_eq!(ready.rows.len(), 1);
        assert!(!ready.rows[0].deletable);
        history.report_visible_rows(Some(Vec::new()));
        let result = tokio::select! {
            result = step("проверка запрета удаления", history.delete_message(LAST.into())) => result,
            _ = api.next_request(ALICE) => panic!("недоступное удаление вызвало сетевой запрос"),
        };
        assert_eq!(result, Err(MobileHistoryError::MessageUnavailable));
        history.close();
    }
}

/// После отказа строка остаётся, а подтверждённое удаление обе истории получают из Core.
#[tokio::test]
async fn deletion_checks_permissions_and_waits_for_history_event() {
    let (api, auth, mobile, sync, alice) = deletion_fixture(false, "native").await;
    let current = generation(&auth, &alice);
    let own = deletion_message(LAST, "03", ALICE, "своё сообщение").replace(TOPIC, FIRST);
    let incoming = deletion_message(FIRST, "02", BORIS, "чужое сообщение");
    let open = async || {
        let history = mobile
            .open_direct_history(alice.clone().into(), current, CHAT.into())
            .unwrap();
        allow_deletion_stream(&api, false, "native").await;
        let latest = api.request(ALICE, "/messages/", None).await;
        Api::reply(latest, "200 OK", None, &format!("[{own},{incoming}]")).await;
        allow_deletion_stream(&api, false, "native").await;
        composer_state(&history, |shot| {
            shot.composer == MobileComposerAvailability::Ready
        })
        .await;
        history.report_visible_rows(Some(Vec::new()));
        history
    };
    let history = open().await;
    let other_window = open().await;
    let rows = history.snapshots.borrow().rows.clone();
    assert!(!rows[0].deletable);
    assert!(rows[1].deletable);
    for id in [FIRST, TOPIC] {
        assert_eq!(
            history.delete_message(id.into()).await,
            Err(MobileHistoryError::MessageUnavailable),
        );
    }

    let delete_at_server = async |status| {
        allow_deletion_stream(&api, false, "native").await;
        let topic = api
            .request(ALICE, &format!("/stream_topics/{FIRST}"), None)
            .await;
        let body = format!(
            r#"{{"uuid":"{FIRST}","stream_uuid":"{CHAT}","project_id":"{PROJECT}","user_uuid":"{ALICE}","notification_mode":"default","is_done":false}}"#
        );
        Api::reply(topic, "200 OK", None, &body).await;
        let resource = api.request(ALICE, &format!("/messages/{LAST}"), None).await;
        Api::reply(resource, "200 OK", None, &own).await;
        let request = api.request(ALICE, &format!("/messages/{LAST}"), None).await;
        Api::reply(request, status, None, "").await;
    };
    let (denied, ()) = tokio::join!(
        history.delete_message(LAST.into()),
        delete_at_server("403 Forbidden"),
    );
    assert_eq!(denied, Err(MobileHistoryError::DeleteForbidden));
    assert_eq!(history.snapshots.borrow().rows.len(), 2);

    let (applied, ()) = tokio::join!(
        history.delete_message(LAST.into()),
        delete_at_server("204 No Content"),
    );
    assert_eq!(applied, Ok(()));
    assert_eq!(history.snapshots.borrow().rows.len(), 2);
    assert_eq!(
        other_window.delete_message(LAST.into()).await,
        Err(MobileHistoryError::ActionUnconfirmed),
    );

    sync.apply(
        &alice,
        SessionGeneration(current),
        SOURCE_ID,
        Event::HistoryChanged {
            cursor: Cursor {
                epoch_generation: "test".into(),
                epoch_version: 1,
            },
            change: HistoryChange::RemoveMessage(LAST.into()),
        },
    )
    .unwrap();
    for window in [&history, &other_window] {
        let remainder = composer_state(window, |shot| shot.rows.len() == 1).await;
        assert_eq!(remainder.rows[0].id, FIRST);
        assert_eq!(
            window.delete_message(LAST.into()).await,
            Err(MobileHistoryError::MessageUnavailable),
        );
    }
    history.close();
    assert_eq!(
        history.delete_message(LAST.into()).await,
        Err(MobileHistoryError::Closed),
    );
}

/// Несколько самостоятельных цитат сохраняют порядок и не разбирают чужие URN в тексте.
#[test]
fn multiple_quotes_preserve_visible_blocks_and_other_urns() {
    let input = format!(
        "[Анна](urn:quote:{FIRST}?text=Hello)\n\nТекст [файл](urn:file:{LAST})\n\n[Борис](urn:quote:{LAST}?text=World)"
    );
    let blocks = multiple_quote_blocks(&input, &[]).expect("две цитаты");
    assert_eq!(blocks.len(), 3);
    let first = blocks[0].quote.as_ref().expect("первая цитата");
    assert_eq!(first.source_id, FIRST);
    assert_eq!(first.author, "Анна");
    assert_eq!(first.fragment.as_deref(), Some("Hello"));
    assert_eq!(blocks[1].text.as_deref(), Some("Текст файл"));
    let last = blocks[2].quote.as_ref().expect("вторая цитата");
    assert_eq!(last.source_id, LAST);
    assert_eq!(last.fragment.as_deref(), Some("World"));
}

/// Одиночная цитата остаётся на существующем пути заголовка.
#[test]
fn single_quote_keeps_existing_header() {
    let input = format!("[Анна](urn:quote:{FIRST}?text=Hello)\n\nОтвет");
    assert!(multiple_quote_blocks(&input, &[]).is_none());
    let header = MobileQuoteHeader::from_markdown(&input).expect("обычный заголовок");
    assert_eq!(header.source_id, FIRST);
    assert_eq!(header.answer, "Ответ");
    assert!(multiple_quote_blocks(&format!("[файл](urn:file:{FIRST})"), &[]).is_none());
}

/// Скрывает только ссылки с выданной карточкой и оставляет подпись остальных вложений.
#[test]
fn attachment_presentation_uses_only_issued_cards() {
    let attachment = MobileReceivedAttachment {
        id: FIRST.to_owned(),
        display_name: "данные.txt".into(),
        kind: MobileReceivedAttachmentKind::File,
        content_type: None,
        size_bytes: None,
    };
    let input = format!(
        "До [один](urn:file:{FIRST}) между [два](urn:file:{LAST}) после [сайт](https://example.test) и [другое](urn:other:value)"
    );
    let actual = attachment_presentation(&input, &[attachment.clone()]);
    assert_eq!(
        actual,
        "До  между два после [сайт](https://example.test) и [другое](urn:other:value)"
    );
    let message =
        format!("[А](urn:quote:{FIRST}?text=One)\n\n{input}\n\n[Б](urn:quote:{LAST}?text=Two)");
    let blocks = multiple_quote_blocks(&message, &[attachment]).unwrap();
    assert_eq!(blocks[1].text.as_deref(), Some(actual.as_str()));
    assert_eq!(
        blocks[0].quote.as_ref().unwrap().fragment.as_deref(),
        Some("One")
    );
    assert_eq!(
        blocks[2].quote.as_ref().unwrap().fragment.as_deref(),
        Some("Two")
    );
}

/// Обрыв HTTPS при проверке защищённой темы восстанавливается на SourceReady в той же подписке.
#[tokio::test]
async fn protected_composer_recovers_after_destination_connection_drops() {
    use workspace_core::messenger::encryption::GroupKey;

    const KEY_ID: &str = "00000000-0000-0000-0000-000000000099";
    use crate::session::tests::TestIam;
    use workspace_core::auth::{IamClient, IamError, IamProject, IamToken};

    struct FixtureIam {
        server: String,
        inner: TestIam,
    }
    impl IamClient for FixtureIam {
        fn normalize_server(&self, _: &str) -> Result<String, IamError> {
            Ok(self.server.clone())
        }
        fn login(
            &self,
            s: &str,
            u: &str,
            p: &str,
            otp: Option<&str>,
        ) -> Result<IamToken, IamError> {
            self.inner.login(s, u, p, otp)
        }
        fn projects(&self, s: &str, t: &str) -> Result<Vec<IamProject>, IamError> {
            self.inner.projects(s, t)
        }
        fn select_project(&self, s: &str, u: &str, p: &str) -> Result<IamToken, IamError> {
            self.inner.select_project(s, u, p)
        }
        fn refresh(&self, s: &str, u: &str) -> Result<IamToken, IamError> {
            self.inner.refresh(s, u)
        }
    }
    let (api, original_auth, original, _, _) = Api::profile_for_project(None).await;
    let server = sign_in(&original_auth, ALICE).server;
    let directory = tempfile::tempdir().unwrap();
    let accounts = workspace_core::auth::JsonAccountStore::open(directory.path()).unwrap();
    let auth = Auth::new(
        Arc::new(FixtureIam {
            server,
            inner: TestIam::default(),
        }),
        Arc::new(accounts),
        Arc::new(crate::login_storage::LoginStorage::default()),
    );
    let (_, original_services) = original.direct_chat_services().unwrap();
    let sync = Arc::new(CoreSync::new(
        auth.clone(),
        Arc::new(Storage::in_memory().unwrap()),
    ));
    let original = MobileAuth::with_profile(
        auth.clone(),
        None,
        Some(HistoryServices {
            sync: sync.clone(),
            ..original_services
        }),
    );
    let (_, mut services) = original.direct_chat_services().unwrap();
    services.source = Arc::new(
        MessengerSource::with_private_ca(CertificateDer::from_pem_slice(CA).unwrap().as_ref())
            .unwrap()
            .with_chat_encryption(services.encryption.clone(), services.device_id),
    );
    services.read_executor = Some(tokio::runtime::Handle::current());
    let mobile = MobileAuth::with_profile(auth.clone(), None, Some(services.clone()));
    let alice = sign_in(&auth, ALICE);
    let current = generation(&auth, &alice);
    mobile
        .save_preferred_account(alice.clone().into(), current)
        .unwrap();
    let activation = services.encryption.current_activation().unwrap();
    services
        .encryption
        .save_key(
            &activation,
            CHAT.parse().unwrap(),
            KEY_ID.parse().unwrap(),
            &GroupKey::from_bytes([7; 32]),
        )
        .unwrap();
    let history = mobile
        .open_direct_history(alice.clone().into(), current, CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    Api::reply(latest, "200 OK", None, "[]").await;
    let stream = format!(
        r#"{{"uuid":"{CHAT}","private":true,"is_archived":false,"direct_user_uuid":"{BORIS}","notification_mode":"all_messages","project_id":"project","user_uuid":"{ALICE}","default_topic_uuid":"{TOPIC}","source_name":"native","encryption":true,"current_encryption_key_uuid":"{KEY_ID}"}}"#
    );
    let plain = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    Api::reply(plain, "200 OK", None, &stream).await;
    let interrupted = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    drop(interrupted);
    composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::Unavailable
    })
    .await;

    let cursor = Cursor {
        epoch_generation: "protected-reconnect".into(),
        epoch_version: 1,
    };
    sync.apply(
        &alice,
        SessionGeneration(current),
        SOURCE_ID,
        Event::SourceReady(cursor),
    )
    .unwrap();
    let plain = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    Api::reply(plain, "200 OK", None, &stream).await;
    let encrypted = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
    Api::reply(encrypted, "200 OK", None, &stream).await;
    let topic = api
        .request(ALICE, &format!("/stream_topics/{TOPIC}"), None)
        .await;
    let body = format!(
        r#"{{"uuid":"{TOPIC}","stream_uuid":"{CHAT}","project_id":"project","user_uuid":"{ALICE}","notification_mode":"default","is_done":false}}"#
    );
    Api::reply(topic, "200 OK", None, &body).await;
    composer_state(&history, |shot| {
        shot.composer == MobileComposerAvailability::EncryptedReady
    })
    .await;

    let (sent, ()) = tokio::join!(
        history.send_text("защищённый повтор".into()),
        async {
            let encrypted = api.request(ALICE, &format!("/streams/{CHAT}"), None).await;
            Api::reply(encrypted, "200 OK", None, &stream).await;
            let topic = api
                .request(ALICE, &format!("/stream_topics/{TOPIC}"), None)
                .await;
            Api::reply(topic, "200 OK", None, &body).await;
        }
    );
    assert!(sent.is_ok());
}

/// Сетевой поиск имени работает, когда вызывающая сторона не имеет Tokio runtime.
#[tokio::test]
async fn reaction_participant_lookup_from_foreign_executor() {
    let (api, auth, mobile, _, _) = Api::profile_with_executor(None, None, true).await;
    let alice = sign_in(&auth, ALICE);
    let history = mobile
        .open_direct_history(alice.clone().into(), generation(&auth, &alice), CHAT.into())
        .unwrap();
    api.allow(ALICE).await;
    let latest = api.request(ALICE, "/messages/", None).await;
    let incoming =
        message(FIRST, "02", ALICE, BORIS, "тест").replacen('{', r#"{"source_name":"native","#, 1);
    Api::reply(latest, "200 OK", Some("prev"), &format!("[{incoming}]")).await;
    api.allow_target(ALICE, TOPIC, "native").await;
    composer_state(&history, |shot| {
        shot.rows
            .iter()
            .any(|row| row.forward_author.as_deref() == Some(BORIS))
    })
    .await;
    let lookup = std::thread::spawn(move || {
        futures::executor::block_on(history.reaction_participant_name(BORIS.into()))
    });
    let request = api.request(ALICE, &format!("/users/{BORIS}"), None).await;
    Api::reply(request, "404 Not Found", None, "{}").await;
    assert_eq!(
        tokio::task::spawn_blocking(move || lookup.join().unwrap())
            .await
            .unwrap(),
        None
    );
}
