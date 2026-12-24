//! Проверяет путь от окна через каталог и очередь до локального HTTPS/WSS-сервера.

mod activity_drafts;
mod activity_stars;
mod calendar;
mod composer_attachments;
mod drafts;
mod encryption;
mod fragment_forward;
mod gallery;
mod key_lifecycle;
mod mail;
mod media;
mod member_direct;
mod message_navigation;
mod new_chats;
mod notification_groups;
mod polls;
mod position;
mod reactions;
mod read_boundary;
mod shared_scenario;
mod stand_scenario;
mod stickers;

use std::{
    convert::Infallible,
    net::{Ipv4Addr, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use futures::SinkExt;
use gpui::{ClipboardItem, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot, watch};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::derive_accept_key,
        protocol::{CloseFrame, Role, frame::coding::CloseCode},
    },
};
use uuid::Uuid;
use workspace_core::{
    auth::{
        AccountRecord, AccountStore, IamClient, IamError, IamProject, IamToken, SecretStore,
        StoreError,
    },
    context::OwnerContext,
    messenger::{SOURCE_ID, details::SidebarDetails},
    storage::{Message as StoredMessage, MessageBody, Storage},
    sync::Event,
};

use super::*;
use crate::{
    gpui_client::{bind_keys, contracts::ConversationAddress, runtime::RuntimeEvents},
    platform::JsonAccountStore,
};

const USER: &str = "10000000-0000-4000-8000-000000000001";
const PEER: &str = "10000000-0000-4000-8000-000000000002";
const PROJECT: &str = "10000000-0000-4000-8000-000000000003";
const ORGANIZATION: &str = "10000000-0000-4000-8000-000000000004";
const STREAM: &str = "10000000-0000-4000-8000-000000000005";
const TOPIC: &str = "10000000-0000-4000-8000-000000000006";
const CHANNEL: &str = "10000000-0000-4000-8000-000000000007";
const CHANNEL_DEFAULT: &str = "10000000-0000-4000-8000-000000000008";
const CHANNEL_TOPIC: &str = "10000000-0000-4000-8000-000000000009";
const CHANNEL_BINDING: &str = "10000000-0000-4000-8000-000000000010";
const INVITEE: &str = "10000000-0000-4000-8000-000000000011";
const CHANNEL_OWNER_BINDING: &str = "10000000-0000-4000-8000-000000000012";
const INVITEE_BINDING: &str = "10000000-0000-4000-8000-000000000013";
const NEXT_DIRECT_TOPIC: &str = "10000000-0000-4000-8000-000000000014";
const PICK_INVITEE: &str = "details-member-picker-user-10000000-0000-4000-8000-000000000011";
const REMOVE_INVITEE: &str = "details-remove-member-10000000-0000-4000-8000-000000000013";
const INVITEE_PROFILE_ROW: &str = "details-member-10000000-0000-4000-8000-000000000011";
const INVITEE_EMAIL: &str = "invitee@fixture.test";
const LEAVE_CHANNEL: &str = "details-remove-member-10000000-0000-4000-8000-000000000010";
const CHANNEL_SECOND_TOPIC_ROW: &str = "details-topic-10000000-0000-4000-8000-000000000008";
const BINDINGS: &str = "/api/workspace/v1/messenger/stream_bindings/";
const OLD_ROW: Uuid = Uuid::from_u128(71);
const FRESH_ROW: Uuid = Uuid::from_u128(72);
const PEER_ROW: Uuid = Uuid::from_u128(73);
const MARKER: &str =
    "Первая строка синтетического черновика.\nВторая строка для проверки роста.\nТретья строка.";
const MESSAGES: &str = "/api/workspace/v1/messenger/messages/";
const STREAMS: &str = "/api/workspace/v1/messenger/streams/";
const TOPICS: &str = "/api/workspace/v1/messenger/stream_topics/";
const FOLDERS: &str = "/api/workspace/v1/messenger/folders/";
const CHAT_ROW: &str = "catalog-chat-10000000-0000-4000-8000-000000000005";
const CHANNEL_ROW: &str = "catalog-chat-10000000-0000-4000-8000-000000000007";
const CHANNEL_CHEVRON: &str = "catalog-stream-expand-10000000-0000-4000-8000-000000000007";
const CHANNEL_TOPIC_ROW: &str =
    "catalog-topic-10000000-0000-4000-8000-000000000007-10000000-0000-4000-8000-000000000009";
const CHANNEL_HISTORY: Uuid = Uuid::from_u128(84);
const DETAILS_TRIGGER: &str = "conversation-details-trigger";
const DETAILS_PANEL: &str = "conversation-details-panel";
const DETAILS_FIRST_ROW: u128 = 200;
const DETAILS_LAST_ROW: u128 = 240;
const TIMEOUT: Duration = Duration::from_secs(5);

/// Восстанавливает синтетическую сессию без системных токенов.
struct LocalIam;

impl IamClient for LocalIam {
    /// Тестовый URL уже записан в профиле.
    fn normalize_server(&self, _: &str) -> Result<String, IamError> {
        unreachable!()
    }

    /// Для сохранённого профиля новый вход не нужен.
    fn login(&self, _: &str, _: &str, _: &str, _: Option<&str>) -> Result<IamToken, IamError> {
        unreachable!()
    }

    /// В сохранённом профиле проект уже выбран.
    fn projects(&self, _: &str, _: &str) -> Result<Vec<IamProject>, IamError> {
        unreachable!()
    }

    /// Повторный выбор проекта не участвует в этом сценарии.
    fn select_project(&self, _: &str, _: &str, _: &str) -> Result<IamToken, IamError> {
        unreachable!()
    }

    /// Возвращает полномочия одного тестового входа.
    fn refresh(&self, _: &str, refresh: &str) -> Result<IamToken, IamError> {
        let (user, token) = match refresh {
            "local-refresh" => (USER, "local-user"),
            "local-peer-refresh" => (PEER, "local-peer"),
            _ => unreachable!(),
        };
        Ok(IamToken {
            access_token: token.into(),
            refresh_token: None,
            expires_in: Duration::from_secs(3600),
            user_id: user.into(),
            project_id: Some(PROJECT.into()),
            organization_id: Some(ORGANIZATION.into()),
        })
    }
}

/// Поставляет готовое тестовое значение для одной записи профиля.
struct LocalSecrets;

impl SecretStore for LocalSecrets {
    /// Выдаёт маркер только синтетическому входу.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(match key.rsplit_once(':').map(|(_, nonce)| nonce) {
            Some("00000000-0000-0000-0000-000000000000") => Some("local-refresh".into()),
            Some(PEER) => Some("local-peer-refresh".into()),
            _ => None,
        })
    }

    /// В этом прогоне IAM не меняет маркер входа.
    fn save(&self, _: &str, _: &str) -> Result<(), StoreError> {
        unreachable!()
    }

    /// Синтетический маркер не занимает места в системном хранилище.
    fn remove(&self, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Задерживает ровно первый запрос истории A, пока тест не вернётся в его разговор.
struct DelayedHistory {
    unblock: Mutex<Option<oneshot::Receiver<()>>>, // Канал удержания первого ответа A.
    requested: AtomicBool,                         // Сервер принял запрос первой истории A.
}

/// Переключает только журнал B на новую позицию или эпоху и доставляет живые события.
struct Recovery {
    changed_epoch: bool,  // True меняет эпоху, false обрезает прежнюю.
    rejected: AtomicBool, // После сброса REST отдаёт новую позицию и счётчик B.
    live: broadcast::Sender<RecoverySignal>, // Кадры для сокета B в порядке отправки.
}

/// Определяет, какой кадр должен получить уже подключённый B.
#[derive(Clone)]
enum RecoverySignal {
    RejectCursor, // Сервер больше не принимает прежнюю позицию.
    Event(Value), // Обычное событие журнала, переданное B.
}

impl Recovery {
    /// Даёт текущую начальную позицию и счётчик одного аккаунта.
    fn baseline(&self, user: &str) -> (&'static str, u64, u32) {
        if user == USER {
            return ("local", 1, 4);
        }
        if !self.rejected.load(Ordering::SeqCst) {
            return ("local", 1, 6);
        }
        if self.changed_epoch {
            ("next", 1, 7)
        } else {
            ("local", 50, 7)
        }
    }

    /// Сдвигает журнал B и просит его старый сокет отклонить курсор.
    fn reject(&self) {
        self.rejected.store(true, Ordering::SeqCst);
        assert!(self.live.send(RecoverySignal::RejectCursor).is_ok());
    }

    /// Передаёт B одно штатное событие текущей эпохи.
    fn event(&self, offset: u64, object: &str, action: &str, payload: Value) {
        let (epoch, base, _) = self.baseline(PEER);
        let event = json!({
            "schema_version":1, "uuid":Uuid::new_v4(),
            "epoch_generation":epoch, "epoch_version":base + offset,
            "project_id":PROJECT, "user_uuid":PEER,
            "object_type":object, "action":action, "payload":payload,
        });
        assert!(self.live.send(RecoverySignal::Event(event)).is_ok());
    }

    /// Передаёт B сообщение и следующий за ним новый счётчик непрочитанного.
    fn incoming(&self, id: Uuid, unread: u32) {
        self.event(1, "message", "created", json!({
            "kind":"message.created", "uuid":id, "source_name":"native",
            "is_own":false, "read":false, "author_uuid":USER, "stream_uuid":STREAM, "topic_uuid":TOPIC,
            "payload":{"kind":"markdown", "content":"Строка локального сценария"},
        }));
        self.event(
            2,
            "folder",
            "updated",
            json!({
                "kind":"folder.updated","uuid":Uuid::nil(),"unread_count":unread,
            }),
        );
    }
}

/// Подтверждённый HTTP POST в тему с привязкой к тестовому аккаунту.
struct TopicPost {
    author: &'static str, // Вход из токена запроса.
    id: Uuid,             // Публичный UUID из канонического UUID и явной темы.
}

/// Состояние темы, управляемое тестом перед проверкой редактора или очереди.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TopicGate {
    #[default]
    Open, // Канал допускает обычный текст, тема открыта.
    Closed,      // Тема закрылась.
    Encrypted,   // Канал требует защищённые сообщения.
    WrongStream, // Тема в ответе принадлежит другому стриму.
    Unknown,     // В ответе отсутствует признак is_done.
}

/// Наблюдения за попытками записи в явную тему канала.
#[derive(Default)]
struct TopicAcceptance {
    gate: Mutex<TopicGate>,      // Текущее состояние на локальном сервере.
    attempts: AtomicUsize,       // Все попытки POST, даже с неверным адресом.
    sent: Mutex<Vec<TopicPost>>, // Подтверждённые POST в тему.
}

const AVATAR_FILE: &str = "33333333-3333-4333-8333-333333333333";
const AVATAR_REPLACEMENT: &str = "33333333-3333-4333-8333-333333333334";
const OWN_AVATAR_FILE: &str = "33333333-3333-4333-8333-333333333335";
const AVATAR_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 2, 0,
    0, 0, 253, 212, 154, 115, 0, 0, 0, 16, 73, 68, 65, 84, 120, 156, 99, 208, 205, 222, 13, 68, 12,
    16, 10, 0, 34, 234, 5, 77, 31, 20, 234, 4, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// Моделирует владельца A, участника B и приглашение третьего пользователя.
#[derive(Default)]
struct ChannelMembership {
    invited: AtomicBool, // Третий пользователь присутствует в составе канала.
    left: AtomicBool,    // B удалил собственную привязку.
    invitee_unavailable: AtomicBool, // Адресный запрос профиля приглашённого возвращает 404.
    invitee_gate: Mutex<Option<watch::Receiver<bool>>>, // Удерживает профиль до смены входа.
    invitee_waiting: AtomicBool, // Запрос профиля дошёл до сервера и ждёт разрешения.
}

impl ChannelMembership {
    /// Даёт привязки всем участникам без изменения UUID между аккаунтами.
    fn bindings(&self) -> Value {
        let binding = |id, user, role| {
            json!({
                "uuid": id, "stream_uuid": CHANNEL, "project_id": PROJECT,
                "user_uuid": user, "role": role,
            })
        };
        let mut rows = vec![binding(CHANNEL_OWNER_BINDING, USER, "owner")];
        if !self.left.load(Ordering::SeqCst) {
            rows.push(binding(CHANNEL_BINDING, PEER, "member"));
        }
        if self.invited.load(Ordering::SeqCst) {
            rows.push(binding(INVITEE_BINDING, INVITEE, "member"));
        }
        Value::Array(rows)
    }

    /// Возвращает небольшие профили для списка участников и поиска.
    fn profile(id: &str) -> Value {
        let name = match id {
            USER => "Владелец канала",
            PEER => "Участник канала",
            INVITEE => "Новый коллега",
            _ => unreachable!(),
        };
        json!({
            "uuid": id, "username": name, "first_name": name, "status": "active",
            "email": (id == INVITEE).then_some(INVITEE_EMAIL),
        })
    }
}

/// Управляет ответами профиля и проверяет, какого пользователя запросил каждый вход.
#[derive(Default)]
struct DetailsFixture {
    reflow: bool, // Два длинных сообщения для проверки переноса у опоры и хвоста.
    avatar_fetches: AtomicUsize, // Сколько раз сервер прочитал изображение собеседника.
    profile_avatar: Option<OwnAvatarFixture>, // Включает отдельные счётчики аватара текущего входа.
    users: Mutex<Vec<(&'static str, &'static str)>>, // Токен владельца и UUID собеседника.
    unblock: Mutex<Option<watch::Receiver<bool>>>, // Удерживает ответы профиля собеседника B.
    live: Mutex<Option<broadcast::Sender<RecoverySignal>>>, // Кадры журнала аккаунта A.
    membership: Option<ChannelMembership>, // Сценарий приглашения, удаления и выхода.
    notifications_muted: AtomicBool, // Последняя настройка канала на сервере.
    topic_followed: AtomicBool, // Участник включил отслеживание через меню второй темы.
    channel_requests: AtomicUsize, // Число чтений тем для построения сведений.
    omit_stream_user: AtomicBool, // Имитирует старый ответ, который не подтверждает владельца.
}

/// Отдельные запросы к своему фото для проверки всех его виджетов.
#[derive(Default)]
struct OwnAvatarFixture {
    lookups: AtomicUsize,   // Число чтений ссылки на своё фото по UUID пользователя.
    downloads: AtomicUsize, // Число скачиваний его файла.
    status_updates: Mutex<Vec<Value>>, // Запрошенные правки статуса текущего пользователя.
    public_email: Option<&'static str>, // Адрес из справочника Workspace.
    iam_email: Option<&'static str>, // Адрес из личной карточки IAM.
    iam_gate: Option<watch::Receiver<bool>>, // Удерживает ответ IAM до проверки данных справочника.
    iam_reads: AtomicUsize, // Число запросов своего профиля IAM.
}

/// Профили двух старых входов с управляемой задержкой IAM для второго.
struct LegacyOwnProfiles {
    reads: Mutex<Vec<&'static str>>, // Какие входы прочитали свой профиль в справочнике.
    peer_identity_gate: watch::Receiver<bool>, // Разрешает ответ IAM второго входа.
}

impl DetailsFixture {
    /// Считает сведения и чтения ссылки только для выбранной пары владельца и собеседника.
    fn user_reads(&self, owner: &str, peer: &str) -> usize {
        self.users
            .lock()
            .unwrap()
            .iter()
            .filter(|&&(account, user)| account == owner && user == peer)
            .count()
    }
}

/// Записывает наблюдения сервера о готовности подключений и принятой отправке.
#[derive(Default)]
struct Received {
    calendar: Option<calendar::Fixture>, // Каталоги и управляемые ответы периода Calendar.
    mail: Option<mail::Fixture>,         // Почтовые ящики и управляемые ответы страниц.
    shared: Option<shared_scenario::Fixture>, // Общая история двух тестовых участников.
    media: Option<media::Fixture>,       // Карточка фото из обычного сообщения и наблюдения HTTPS.
    composer_attachments: Option<composer_attachments::Fixture>, // Multipart, удаление и отправка вложений.
    stickers: Option<stickers::Fixture>, // Каталог, медиа и сообщения со стикерами.
    polls: Option<polls::Fixture>,       // Отказ, подтверждение и событие создания опроса.
    drafting: Option<drafts::Fixture>,   // Сообщения и задержка проверки цитаты для черновиков.
    stars: Option<activity_stars::Fixture>, // Личная отметка сообщения и её события.
    server_drafts: Option<activity_drafts::Fixture>, // Страницы, чтение и удаление серверных черновиков.
    encrypted_history: bool,                         // Штатный каталог и история защищённой лички.
    fragment_forward: Option<fragment_forward::Fixture>, // Снимок и отправка защищённого фрагмента.
    protected_wire: Option<encryption::ProtectedWire>, // Служебные сообщения и очередь E2EE.
    lifecycle_wire: Option<key_lifecycle::Fixture>,  // Создание и ротация ключей нативного канала.
    encrypted_edits: Mutex<HashMap<Uuid, &'static str>>, // Текущие REST-версии защищённых сообщений.
    encryption_live: Option<broadcast::Sender<RecoverySignal>>, // Правки шифротекста через настоящий WSS.
    history_position: Option<position::Fixture>, // Длинная личка и управляемая догрузка старой страницы.
    message_navigation: Option<message_navigation::Fixture>, // Цели перехода и задержка страницы истории.
    notification_groups: Option<notification_groups::Fixture>, // Живые сообщения, флаги и счётчики баннеров.
    read_boundary: Option<read_boundary::Fixture>, // Серверная граница чтения и отложенные счётчики.
    reactions: Option<reactions::Fixture>,         // Реакция в истории и её серверные команды.
    sent: Mutex<Vec<(Uuid, &'static str)>>, // Публичный UUID и тема принятого POST в порядке поступления.
    direct_body: Option<&'static str>, // Ожидаемый текст личного POST; без него используется MARKER.
    ready: AtomicUsize,                // Сколько подключений подтвердили готовность через WSS.
    targets: AtomicUsize,              // Сколько проверок доступа к стриму вернул HTTPS.
    direct_topic_changed: AtomicBool,  // Стрим лички объявляет другую тему по умолчанию.
    direct_topics: bool,               // Каталог возвращает общую и дополнительную темы лички.
    direct_encrypted: AtomicBool, // После открытия редактора обычный текст может стать недоступен.
    direct_unavailable: AtomicBool, // Проверка стрима лички временно отвечает 503.
    delayed: Option<DelayedHistory>, // Сценарий позднего ответа, если тест его включил.
    recovery: Option<Recovery>,   // Сценарий сброса курсора, если тест его включил.
    topic: Option<TopicAcceptance>, // Канал с явной темой для UI-12.
    details: Option<DetailsFixture>, // Ответы для правой панели UI-13.
    legacy_own_profiles: Option<LegacyOwnProfiles>, // Профили для проверки подписей старых входов.
    folders: Mutex<HashMap<(&'static str, Uuid), Value>>, // Папки, созданные в тестовых входах.
    folder_posts: AtomicUsize,    // Число запросов создания, дошедших через HTTPS.
    new_chats: Option<new_chats::Fixture>, // Справочник, новые стримы и добавление участников.
    member_direct: Option<member_direct::Fixture>, // Ответы поиска и создания лички из карточки участника.
}

impl Received {
    /// Выбирает UUID, который сервер объявляет для новой отправки в личку.
    fn direct_topic(&self) -> &'static str {
        if self.direct_topic_changed.load(Ordering::SeqCst) {
            NEXT_DIRECT_TOPIC
        } else {
            TOPIC
        }
    }
}

/// Держит локальный сервер, пока существует сценарий.
struct Server {
    address: String,      // Обычный URL тестового профиля с временным портом.
    state: Arc<Received>, // Наблюдения тестового сервера, без журналирования текста.
    stop: Option<oneshot::Sender<()>>, // Завершает локальную сеть.
    thread: Option<std::thread::JoinHandle<()>>, // Ждёт закрытия сокетов.
}

impl Server {
    /// Открывает только loopback и запускает обычный HTTPS/WS на отдельном потоке.
    fn start() -> Self {
        Self::serve(Received::default())
    }

    /// Запускает два сохранённых входа с доступом к тестовому каналу.
    fn start_with_topic() -> Self {
        Self::serve(Received {
            topic: Some(TopicAcceptance::default()),
            ..Received::default()
        })
    }

    /// Запускает сервер с отдельным сигналом выдачи первого ответа A.
    fn start_with_delayed_history() -> (Self, oneshot::Sender<()>) {
        let (release, unblock) = oneshot::channel();
        let server = Self::serve(Received {
            delayed: Some(DelayedHistory {
                unblock: Mutex::new(Some(unblock)),
                requested: AtomicBool::new(false),
            }),
            ..Received::default()
        });
        (server, release)
    }

    /// Запускает сервер с управляемым сбросом журнала B.
    fn start_with_recovery(changed_epoch: bool) -> Self {
        Self::serve(Received {
            recovery: Some(Recovery {
                changed_epoch,
                rejected: AtomicBool::new(false),
                live: broadcast::channel(16).0,
            }),
            ..Received::default()
        })
    }

    /// Подключает сценарий к обычным HTTPS/WSS-сокетам клиента.
    fn serve(state: Received) -> Self {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = format!("https://{}", socket.local_addr().unwrap());
        socket.set_nonblocking(true).unwrap();
        let (stop, mut stopping) = oneshot::channel();
        let state = Arc::new(state);
        let received = state.clone();
        // Тестовые сертификаты доверены только клиенту локального сценария.
        let cert = CertificateDer::from_pem_slice(include_bytes!(
            "../../../../../tests/fixtures/tls/localhost.pem"
        ))
        .unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!(
            "../../../../../tests/fixtures/tls/localhost-key.pem"
        ))
        .unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        let tls = TlsAcceptor::from(Arc::new(config));
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let socket = tokio::net::TcpListener::from_std(socket).unwrap();
                    loop {
                        tokio::select! {
                            _ = &mut stopping => break,
                            connection = socket.accept() => {
                                let (stream, _) = connection.unwrap();
                                let state = received.clone();
                                let tls = tls.clone();
                                tokio::spawn(async move {
                                    let Ok(socket) = tls.accept(stream).await else { return };
                                    let route = service_fn(move |request| {
                                        let state = state.clone();
                                        async move { Ok::<_, Infallible>(response(request, state).await) }
                                    });
                                    let _ = http1::Builder::new().serve_connection(TokioIo::new(socket), route).with_upgrades().await;
                                });
                            }
                        }
                    }
                });
        });
        Self {
            address,
            state,
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    /// Закрывает локальное соединение и освобождает выделенный порт.
    fn drop(&mut self) {
        self.stop.take();
        let _ = self.thread.take().unwrap().join();
    }
}

/// Применяет реальные методы и заголовки протокола к синтетическому чату.
async fn response(mut request: Request<Incoming>, state: Arc<Received>) -> Response<Full<Bytes>> {
    let path = request.uri().path();
    if let Some(media) = &state.media {
        media.observe();
    }
    if path == "/api/workspace/v1/events/ws" {
        let protocol = request.headers()[header::SEC_WEBSOCKET_PROTOCOL]
            .to_str()
            .unwrap();
        let two_accounts = state.delayed.is_some()
            || state.shared.is_some()
            || state.notification_groups.is_some()
            || state.recovery.is_some()
            || state.topic.is_some()
            || state.protected_wire.is_some()
            || state.new_chats.is_some()
            || state.mail.is_some()
            || state.calendar.is_some()
            || state.legacy_own_profiles.is_some();
        let user = match protocol {
            "workspace.events.v1.calls, workspace.events.v1, bearer.local-user" => USER,
            "workspace.events.v1.calls, workspace.events.v1, bearer.local-peer" if two_accounts => {
                PEER
            }
            _ => panic!("WSS должен использовать тестовый вход открытого профиля"),
        };
        let (epoch, base, _) = state
            .recovery
            .as_ref()
            .map_or(("local", 1, 0), |r| r.baseline(user));
        let mut live = None;
        let mut after = base;
        if let Some(recovery) = state.recovery.as_ref() {
            let cursor =
                query_value(&request, "last_epoch_version").and_then(|v| v.parse::<u64>().ok());
            if query_value(&request, "epoch_generation") != Some(epoch)
                || cursor.is_none_or(|version| version < base)
            {
                return json_response(StatusCode::GONE, json!({"error":"epoch_pruned"}));
            }
            after = cursor.unwrap();
            if user == PEER {
                live = Some((recovery.live.subscribe(), recovery.changed_epoch));
            }
        }
        if user == USER
            && let Some(sender) = state
                .details
                .as_ref()
                .and_then(|details| details.live.lock().unwrap().clone())
        {
            live = Some((sender.subscribe(), false));
        }
        if user == USER
            && let Some(media) = &state.media
        {
            live = Some((media.live.subscribe(), false));
        }
        if user == USER
            && let Some(sender) = &state.encryption_live
        {
            live = Some((sender.subscribe(), false));
        }
        if user == USER
            && let Some(fixture) = &state.read_boundary
        {
            live = Some((fixture.live.subscribe(), false));
        }
        if let Some(fixture) = &state.polls {
            live = Some((fixture.poll_events(user).subscribe(), false));
        }
        if user == USER
            && let Some(fixture) = &state.stars
        {
            live = Some((fixture.live.subscribe(), false));
        }
        if user == PEER
            && let Some(fixture) = &state.shared
        {
            live = Some((fixture.live.subscribe(), false));
        }
        if let Some(fixture) = &state.notification_groups {
            live = Some((fixture.events(user).subscribe(), false));
        }
        let key = request.headers().get(header::SEC_WEBSOCKET_KEY).unwrap();
        let accept = derive_accept_key(key.as_bytes());
        let upgrade = hyper::upgrade::on(&mut request);
        tokio::spawn(async move {
            let socket = upgrade.await.unwrap();
            let mut ws =
                WebSocketStream::from_raw_socket(TokioIo::new(socket), Role::Server, None).await;
            let ready = json!({"type":"ready","epoch_generation":epoch,"epoch_version":after});
            ws.send(Message::text(ready.to_string())).await.unwrap();
            state.ready.fetch_add(1, Ordering::SeqCst);
            if let Some((mut live, changes_epoch)) = live {
                while let Ok(signal) = live.recv().await {
                    match signal {
                        RecoverySignal::RejectCursor => {
                            if changes_epoch {
                                let frame = json!({"error":"epoch_pruned","reason":"epoch_generation_changed","epoch_generation":"next"});
                                let _ = ws.send(Message::text(frame.to_string())).await;
                            } else {
                                let _ = ws
                                    .close(Some(CloseFrame {
                                        code: CloseCode::from(4410),
                                        reason: "epoch_pruned".into(),
                                    }))
                                    .await;
                            }
                            return;
                        }
                        RecoverySignal::Event(frame) => {
                            ws.send(Message::text(frame.to_string())).await.unwrap()
                        }
                    }
                }
            } else {
                futures::future::pending::<()>().await;
            }
        });
        return Response::builder()
            .status(StatusCode::SWITCHING_PROTOCOLS)
            .header(header::CONNECTION, "upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_PROTOCOL, "workspace.events.v1")
            .header(header::SEC_WEBSOCKET_ACCEPT, accept)
            .body(Full::default())
            .unwrap();
    }

    let (user, peer) = match request.headers()[header::AUTHORIZATION].to_str().unwrap() {
        "Bearer local-user" => (USER, PEER),
        "Bearer local-peer"
            if state.shared.is_some()
                || state.notification_groups.is_some()
                || state.delayed.is_some()
                || state.recovery.is_some()
                || state.topic.is_some()
                || state.protected_wire.is_some()
                || state.new_chats.is_some()
                || state.calendar.is_some()
                || state.mail.is_some()
                || state.legacy_own_profiles.is_some() =>
        {
            (PEER, USER)
        }
        _ => panic!("HTTPS должен использовать тестовый вход открытого профиля"),
    };
    if let Some(fixture) = &state.notification_groups
        && let Some(response) = fixture.response(&request, user)
    {
        return response;
    }
    if let Some(calendar) = &state.calendar
        && calendar::handles(&request)
    {
        return calendar.respond(request, user).await;
    }
    if let Some(mail) = &state.mail
        && mail::handles(path)
    {
        return mail.respond(request, user).await;
    }
    if let Some(fixture) = &state.shared
        && fixture.handles(&request)
    {
        return fixture.response(request, user).await;
    }
    if let Some(fixture) = &state.read_boundary
        && let Some(response) = fixture.response(&request, user, peer)
    {
        return response;
    }
    if let Some(fixture) = &state.composer_attachments
        && fixture.handles(&request)
    {
        return fixture.response(request, user).await;
    }
    if let Some(fixture) = &state.stickers
        && fixture.handles(&request)
    {
        return fixture.response(request, user).await;
    }
    if let Some(fixture) = &state.polls
        && path == MESSAGES
        && request.method() == Method::POST
    {
        return fixture.accept(request, user).await;
    }
    if let Some(fixture) = &state.polls
        && path.starts_with(MESSAGES)
        && path.ends_with("/actions/vote/invoke")
        && request.method() == Method::POST
    {
        return fixture.vote(request, user).await;
    }
    if let Some(fixture) = &state.polls
        && path.starts_with(MESSAGES)
        && path.ends_with("/poll_voters/")
        && request.method() == Method::GET
    {
        return fixture.voters(request, user).await;
    }
    if let Some(media) = &state.media
        && let Some(response) = media.response(&request, user, peer)
    {
        return response;
    }
    if let Some(lifecycle) = &state.lifecycle_wire {
        return lifecycle.response(request, user).await;
    }
    if let Some(protected) = &state.protected_wire {
        let protected_post = (path == MESSAGES && request.method() == Method::POST)
            || (path.starts_with(MESSAGES) && request.method() == Method::PUT);
        if protected_post {
            return protected.accept(request, user).await;
        }
        if let Some(response) = protected.read(&request, user, peer) {
            return response;
        }
    }
    if let Some(forward) = &state.fragment_forward
        && forward.handles(&request)
    {
        return forward.response(request, user, peer).await;
    }
    if let Some(reactions) = &state.reactions
        && reactions.handles(&request)
    {
        return reactions.response(request, user, peer).await;
    }
    if let Some(drafts) = &state.server_drafts
        && let Some(response) = drafts.response(&request, user)
    {
        return response;
    }
    if let Some(stars) = &state.stars
        && stars.handles(&request)
    {
        return stars.response(request, user, peer).await;
    }
    // У активности тот же URL, что у истории, но отдельные фильтры и ответы фикстуры.
    if path == MESSAGES
        && request.method() == Method::GET
        && (query_value(&request, "mentioned") == Some("true")
            || query_value(&request, "starred") == Some("true")
            || query_value(&request, "read") == Some("false"))
    {
        return json_response(StatusCode::OK, json!([]));
    }
    if let Some(fixture) = &state.message_navigation
        && let Some(response) = fixture.response(&request, user, peer).await
    {
        return response;
    }
    if let Some(fixture) = &state.new_chats
        && fixture.handles(&request)
    {
        return fixture.response(request, user, peer).await;
    }
    if let Some(profile) = state
        .member_direct
        .as_ref()
        .and_then(|fixture| fixture.profile_override(path))
    {
        return json_response(StatusCode::OK, profile);
    }
    if let Some(fixture) = &state.member_direct
        && fixture.handles(&request)
    {
        return fixture.response(request, user, peer).await;
    }
    if path == FOLDERS && request.method() == Method::POST {
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let id: Uuid = serde_json::from_value(body["uuid"].clone()).unwrap();
        let mut folder = folder_row(id, body["title"].as_str().unwrap(), "created", 0);
        folder["background_color_value"] = body["background_color_value"].clone();
        state.folder_posts.fetch_add(1, Ordering::SeqCst);
        state
            .folders
            .lock()
            .unwrap()
            .insert((user, id), folder.clone());
        return json_response(StatusCode::CREATED, folder);
    }
    if path == MESSAGES && request.method() == Method::POST {
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let post: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(drafting) = &state.drafting {
            return drafting.accept(user, post);
        }
        if let Some(acceptance) = &state.topic {
            acceptance.attempts.fetch_add(1, Ordering::SeqCst);
            assert_eq!(post["stream_uuid"], CHANNEL);
            assert_eq!(post["topic_uuid"], CHANNEL_TOPIC);
            assert_eq!(post["payload"]["content"], MARKER);
            let canonical = post["uuid"].as_str().unwrap();
            let id = Uuid::new_v5(
                &Uuid::parse_str(CHANNEL_TOPIC).unwrap(),
                canonical.as_bytes(),
            );
            acceptance
                .sent
                .lock()
                .unwrap()
                .push(TopicPost { author: user, id });
            return json_response(
                StatusCode::CREATED,
                topic_message(user, user, id, "2026-11-17T10:01:00Z", MARKER),
            );
        }
        assert_eq!(post["stream_uuid"], STREAM);
        let topic = match post["topic_uuid"].as_str() {
            Some(TOPIC) => TOPIC,
            Some(NEXT_DIRECT_TOPIC) => NEXT_DIRECT_TOPIC,
            _ => panic!("Отправка в неожиданную тему лички"),
        };
        let expected_body = state.direct_body.unwrap_or(MARKER);
        assert_eq!(post["payload"]["content"], expected_body);
        let canonical = post["uuid"].as_str().unwrap();
        let id = Uuid::new_v5(&Uuid::parse_str(topic).unwrap(), canonical.as_bytes());
        let mut sent = state.sent.lock().unwrap();
        let mut row = direct_message(id, topic, sent.len());
        row["payload"]["content"] = json!(expected_body);
        sent.push((id, topic));
        return json_response(StatusCode::CREATED, row);
    }

    if let Some(profiles) = &state.legacy_own_profiles {
        if path == format!("/api/workspace/v1/users/{user}") {
            assert_eq!(request.method(), Method::GET);
            profiles.reads.lock().unwrap().push(user);
            return json_response(
                StatusCode::OK,
                json!({"uuid":user,"username":"second","email":(user == USER).then_some("first@example.test")}),
            );
        }
        if user == PEER && path == format!("/api/core/v1/iam/users/{PEER}") {
            assert_eq!(request.method(), Method::GET);
            let _ = profiles
                .peer_identity_gate
                .clone()
                .wait_for(|ready| *ready)
                .await;
            return json_response(
                StatusCode::OK,
                json!({"uuid":PEER,"username":"second","email":"second@example.test"}),
            );
        }
    }

    if let Some(details) = &state.details {
        if let Some(own) = &details.profile_avatar {
            if path == format!("/api/workspace/v1/users/{USER}/actions/presence/invoke")
                && user == USER
            {
                assert_eq!(request.method(), Method::POST);
                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                own.status_updates.lock().unwrap().push(body.clone());
                return json_response(
                    StatusCode::OK,
                    json!({"uuid":USER,"username":"own","status":body["status"],"status_text":body["text"],"status_emoji":body["emoji"]}),
                );
            }
            if path == format!("/api/workspace/v1/users/{USER}") && user == USER {
                assert_eq!(request.method(), Method::GET);
                own.lookups.fetch_add(1, Ordering::SeqCst);
                return json_response(
                    StatusCode::OK,
                    json!({"uuid":USER,"username":"own","status":"idle","email":own.public_email,"avatar":format!("urn:image:{OWN_AVATAR_FILE}")}),
                );
            }
            if path == format!("/api/core/v1/iam/users/{USER}") && user == USER {
                assert_eq!(request.method(), Method::GET);
                own.iam_reads.fetch_add(1, Ordering::SeqCst);
                if let Some(mut gate) = own.iam_gate.clone() {
                    let _ = gate.wait_for(|ready| *ready).await;
                }
                return json_response(
                    StatusCode::OK,
                    json!({"uuid":USER,"username":"own","email":own.iam_email}),
                );
            }
            if path
                == format!("/api/workspace/v1/messenger/files/{OWN_AVATAR_FILE}/actions/download")
            {
                assert_eq!((request.method(), user), (&Method::GET, USER));
                own.downloads.fetch_add(1, Ordering::SeqCst);
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "image/png")
                    .body(Full::new(Bytes::from_static(AVATAR_PNG)))
                    .unwrap();
            }
        }
        if [AVATAR_FILE, AVATAR_REPLACEMENT].iter().any(|file_id| {
            path == format!("/api/workspace/v1/messenger/files/{file_id}/actions/download")
        }) {
            assert_eq!(request.method(), Method::GET);
            assert_eq!(user, USER);
            details.avatar_fetches.fetch_add(1, Ordering::SeqCst);
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "image/png")
                .body(Full::new(Bytes::from_static(AVATAR_PNG)))
                .unwrap();
        }
        if path == format!("/api/workspace/v1/users/{peer}") {
            assert_eq!(request.method(), Method::GET);
            details.users.lock().unwrap().push((user, peer));
            let waiting = (user == PEER && peer == USER)
                .then(|| details.unblock.lock().unwrap().clone())
                .flatten();
            if let Some(mut waiting) = waiting {
                let _ = waiting.wait_for(|ready| *ready).await;
            }
            let name = if peer == PEER {
                "Собеседник A"
            } else {
                "Собеседник B"
            };
            return json_response(
                StatusCode::OK,
                json!({
                    "uuid": peer, "username":"peer", "first_name":name, "last_name":null,
                    "email":"peer@fixture.test", "status":"idle",
                    "avatar": (peer == PEER).then(|| format!("urn:image:{AVATAR_FILE}")),
                }),
            );
        }
        if let Some(membership) = &details.membership {
            if path == "/api/workspace/v1/users/" {
                return json_response(
                    StatusCode::OK,
                    json!([
                        ChannelMembership::profile(USER),
                        ChannelMembership::profile(PEER),
                        ChannelMembership::profile(INVITEE),
                    ]),
                );
            }
            if let Some(id) = path.strip_prefix("/api/workspace/v1/users/")
                && [USER, PEER, INVITEE].contains(&id)
            {
                if id == INVITEE {
                    if membership.invitee_unavailable.load(Ordering::SeqCst) {
                        return json_response(StatusCode::NOT_FOUND, Value::Null);
                    }
                    let gate = membership.invitee_gate.lock().unwrap().clone();
                    if let Some(mut gate) = gate {
                        membership.invitee_waiting.store(true, Ordering::SeqCst);
                        let _ = gate.wait_for(|ready| *ready).await;
                    }
                }
                return json_response(StatusCode::OK, ChannelMembership::profile(id));
            }
            if path == format!("{STREAMS}{CHANNEL}/actions/add_users/invoke") {
                assert_eq!((request.method(), user), (&Method::POST, USER));
                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(data["member"], json!([INVITEE]));
                membership.invited.store(true, Ordering::SeqCst);
                return json_response(StatusCode::OK, json!({}));
            }
            if request.method() == Method::DELETE
                && let Some(binding) = path.strip_prefix(BINDINGS)
            {
                match (user, binding) {
                    (USER, INVITEE_BINDING) => membership.invited.store(false, Ordering::SeqCst),
                    (PEER, CHANNEL_BINDING) => membership.left.store(true, Ordering::SeqCst),
                    _ => panic!("Недопустимое удаление привязки"),
                }
                return json_response(StatusCode::OK, json!({}));
            }
            if path == format!("{STREAMS}{CHANNEL}")
                && user == PEER
                && membership.left.load(Ordering::SeqCst)
            {
                return json_response(StatusCode::FORBIDDEN, Value::Null);
            }
        }
        if path == format!("{STREAMS}{CHANNEL}/actions/notifications/invoke") {
            assert_eq!(request.method(), Method::POST);
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let data: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(data["notification_mode"], "muted");
            details.notifications_muted.store(true, Ordering::SeqCst);
            return json_response(StatusCode::OK, json!({}));
        }
        if path == format!("{TOPICS}{CHANNEL_DEFAULT}/actions/notifications/invoke") {
            assert_eq!(request.method(), Method::POST);
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let data: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(data["notification_mode"], "follow");
            details.topic_followed.store(true, Ordering::SeqCst);
            return json_response(StatusCode::OK, json!({}));
        }
        if path == BINDINGS && query_value(&request, "stream_uuid") == Some(CHANNEL) {
            if let Some(membership) = &details.membership {
                return json_response(StatusCode::OK, membership.bindings());
            }
            return json_response(
                StatusCode::OK,
                json!([{
                    "uuid": CHANNEL_BINDING, "stream_uuid": CHANNEL, "project_id": PROJECT,
                    "user_uuid": peer, "role": "member"
                }]),
            );
        }
        if path == TOPICS && query_value(&request, "stream_uuid") == Some(CHANNEL) {
            details.channel_requests.fetch_add(1, Ordering::SeqCst);
            let mut selected = channel_topic(user, TopicGate::Open);
            selected["summary"] = json!("Контекст синтетической темы");
            let mut second = channel_topic(user, TopicGate::Open);
            second["uuid"] = json!(CHANNEL_DEFAULT);
            second["name"] = json!("Первая тема");
            second["unread_count"] = json!(2);
            second["active_unread_count"] = json!(0);
            second["passive_unread_count"] = json!(2);
            if details.topic_followed.load(Ordering::SeqCst) {
                second["notification_mode"] = json!("follow");
            }
            return json_response(StatusCode::OK, json!([selected, second]));
        }
    }

    let mut stream = json!({
        "uuid": STREAM, "project_id": PROJECT, "user_uuid": user, "name":"Тестовый чат",
        "private": true, "direct_user_uuid": peer, "is_archived": false,
        "default_topic_uuid": state.direct_topic(),
        "encryption": state.direct_encrypted.load(Ordering::SeqCst), "notification_mode":"all_messages",
    });
    if state.fragment_forward.is_some() || state.read_boundary.is_some() || state.shared.is_some() {
        stream["source_name"] = json!("native");
    }
    if state.protected_wire.is_some() {
        stream["source_name"] = json!("native");
        stream["owner"] = json!(PEER);
        stream["current_encryption_key_uuid"] = json!(encryption::KEY);
        stream["allow_key_sharing_by_holders"] = json!(true);
        if let Some(preview) = state
            .protected_wire
            .as_ref()
            .and_then(encryption::ProtectedWire::preview)
        {
            stream["last_message_uuid"] = json!(preview);
        }
    }
    if state.details.as_ref().is_some_and(|details| {
        details.omit_stream_user.load(Ordering::SeqCst) && path == format!("{STREAMS}{STREAM}")
    }) {
        stream.as_object_mut().unwrap().remove("user_uuid");
    }
    let (epoch, base, unread) = state
        .recovery
        .as_ref()
        .map_or(("local", 1, 0), |r| r.baseline(user));
    let result = match path {
        STREAMS if state.fragment_forward.is_some() || state.polls.is_some() => {
            let mut channel = topic_channel(user, false);
            channel["source_name"] = json!("native");
            json!([stream, channel])
        }
        STREAMS if state.topic.is_some() => json!([stream, topic_channel(user, false)]),
        STREAMS => json!([stream]),
        TOPICS if state.direct_topics => json!([
            {"uuid": TOPIC, "stream_uuid": STREAM, "project_id": PROJECT, "user_uuid": user,
                "name": "Общая", "is_default": true},
            {"uuid": NEXT_DIRECT_TOPIC, "stream_uuid": STREAM, "project_id": PROJECT,
                "user_uuid": user, "name": "Вторая тема"},
        ]),
        TOPICS if state.drafting.as_ref().is_some_and(|draft| !draft.hide_local_topic) && state.topic.is_some() => json!([
            {"uuid": TOPIC, "stream_uuid": STREAM, "project_id": PROJECT, "user_uuid": user,
                "name": "Общая", "is_default": true},
            channel_topic(user, TopicGate::Open),
        ]),
        TOPICS if state.polls.is_some() && let Some(topic) = &state.topic => {
            json!([channel_topic(user, *topic.gate.lock().unwrap())])
        }
        TOPICS if state.topic.is_some() => state
            .member_direct
            .as_ref()
            .and_then(|fixture| fixture.catalog_topics(user))
            .unwrap_or_else(|| json!([channel_topic(user, TopicGate::Open)])),
        MESSAGES
            if state.topic.is_some() && query_value(&request, "stream_uuid") == Some(CHANNEL) =>
        {
            let requested_topic = query_value(&request, "topic_uuid").unwrap();
            if state.details.is_some() && requested_topic == CHANNEL_DEFAULT {
                return json_response(StatusCode::OK, json!([]));
            }
            assert_eq!(requested_topic, CHANNEL_TOPIC);
            let mention = state
                .member_direct
                .as_ref()
                .and_then(member_direct::Fixture::mention_text);
            let mut rows = vec![topic_message(
                user,
                peer,
                CHANNEL_HISTORY,
                "2026-11-17T10:00:00Z",
                mention.as_deref().unwrap_or("Строка синтетической темы"),
            )];
            rows.extend(
                state
                    .topic
                    .as_ref()
                    .unwrap()
                    .sent
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|post| post.author == user)
                    .map(|post| topic_message(user, user, post.id, "2026-11-17T10:01:00Z", MARKER)),
            );
            if let Some(poll) = state.polls.as_ref().and_then(|fixture| fixture.for_reader(user)) {
                rows.insert(0, poll);
            }
            json!(rows)
        }
        MESSAGES if state.history_position.is_some() => {
            return state.history_position.as_ref().unwrap().page(&request, user, peer).await;
        }
        path if state.history_position.is_some() && path.starts_with(MESSAGES) => {
            return state.history_position.as_ref().unwrap().anchor(path, user, peer);
        }
        MESSAGES if state.drafting.is_some() => {
            draft_rows(user, peer)
        }
        MESSAGES if state.encrypted_history => encryption::history(user, peer, &state.encrypted_edits.lock().unwrap()),
        path if state.drafting.is_some() && path.starts_with(MESSAGES) => {
            return state.drafting.as_ref().unwrap().anchor(path, user, peer).await;
        }
        MESSAGES if state.details.is_some() => json!(
            (DETAILS_FIRST_ROW..DETAILS_LAST_ROW)
                .rev()
                .map(|number| json!({
                    "uuid":Uuid::from_u128(number), "stream_uuid":STREAM, "topic_uuid":TOPIC,
                    "user_uuid":user, "project_id":PROJECT, "author_uuid":if number % 2 == 0 { user } else { peer },
                    "created_at":format!("2026-11-17T10:00:{:02}Z", number - DETAILS_FIRST_ROW),
                    "payload":{
                        "kind":"markdown",
                        "content": if state.details.as_ref().is_some_and(|fixture| fixture.reflow) {
                            position::reflow_text(number)
                        } else {
                            "Тестовая строка разной длины. ".repeat(4 + (number as usize) % 5)
                        },
                    },
                }))
                .collect::<Vec<_>>()
        ),
        MESSAGES if state.delayed.is_some() => {
            let delayed = state.delayed.as_ref().unwrap();
            let id = if user == USER {
                let waiting = delayed.unblock.lock().unwrap().take();
                if let Some(waiting) = waiting {
                    delayed.requested.store(true, Ordering::SeqCst);
                    let _ = waiting.await;
                    OLD_ROW
                } else {
                    FRESH_ROW
                }
            } else {
                PEER_ROW
            };
            json!([{
                "uuid": id, "stream_uuid": STREAM, "topic_uuid": TOPIC,
                "user_uuid": user, "project_id": PROJECT, "author_uuid": peer,
                "created_at": "2026-11-17T10:00:00Z",
                "payload": {"kind":"markdown", "content":"Строка тестовой истории"},
            }])
        }
        MESSAGES => json!(state.sent.lock().unwrap().iter().enumerate().rev()
            .filter(|(_, (_, topic))| query_value(&request, "topic_uuid").is_none_or(|id| id == *topic))
            .map(|(position, (id, topic))| direct_message(*id, topic, position))
            .collect::<Vec<_>>()),
        "/api/workspace/v1/events/" if state.recovery.is_some() => {
            let cursor =
                query_value(&request, "epoch_version%3E").and_then(|v| v.parse::<u64>().ok());
            if query_value(&request, "epoch_generation") != Some(epoch)
                || cursor.is_none_or(|version| version < base)
            {
                return json_response(StatusCode::GONE, json!({"error":"epoch_pruned"}));
            }
            json!([])
        }
        TOPICS | "/api/workspace/v1/events/" | "/api/workspace/v1/users/" => json!([]),
        "/api/workspace/v1/epoch/" => json!({"epoch_generation":epoch,"epoch_version":base}),
        path if state.topic.is_some() && path.ends_with(CHANNEL) => {
            state.targets.fetch_add(1, Ordering::SeqCst);
            let gate = *state.topic.as_ref().unwrap().gate.lock().unwrap();
            let mut channel = if let Some(fixture) = &state.member_direct
                && fixture.protected_mention
            {
                fixture.channel_row(user)
            } else {
                topic_channel(user, gate == TopicGate::Encrypted)
            };
            if state.fragment_forward.is_some() || state.polls.is_some() {
                channel["source_name"] = json!("native");
            }
            if let Some(details) = &state.details {
                channel["owner"] = json!(if details.membership.is_some() { USER } else { user });
                if details.notifications_muted.load(Ordering::SeqCst) {
                    channel["notification_mode"] = json!("muted");
                }
            }
            channel
        }
        path if state.details.is_some() && path.ends_with(CHANNEL_DEFAULT) => {
            let mut row = channel_topic(user, TopicGate::Open);
            row["uuid"] = json!(CHANNEL_DEFAULT);
            row["name"] = json!("Первая тема");
            row
        }
        path if state.topic.is_some() && path.ends_with(CHANNEL_TOPIC) => {
            let gate = *state.topic.as_ref().unwrap().gate.lock().unwrap();
            channel_topic(user, gate)
        }
        path if path.ends_with(STREAM) => {
            state.targets.fetch_add(1, Ordering::SeqCst);
            if let Some(drafting) = &state.drafting {
                drafting.wait_destination().await;
            }
            if state.direct_unavailable.load(Ordering::SeqCst) {
                return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
            }
            stream
        }
        path if path.ends_with(TOPIC) || path.ends_with(NEXT_DIRECT_TOPIC) => {
            let topic = path.rsplit('/').next().unwrap();
            json!({"uuid": topic, "stream_uuid": STREAM, "project_id": PROJECT, "user_uuid": user, "notification_mode":"default"})
        }
        FOLDERS => {
            let mut rows = vec![folder_row(Uuid::nil(), "Все чаты", "all", unread)];
            rows.extend(state.folders.lock().unwrap().iter()
                .filter(|((owner, _), _)| *owner == user)
                .map(|(_, folder)| folder.clone()));
            json!(rows)
        }
        path if path.starts_with(FOLDERS) => {
            let id: Uuid = path[FOLDERS.len()..].parse().unwrap();
            if id.is_nil() {
                folder_row(id, "Все чаты", "all", unread)
            } else if let Some(folder) = state.folders.lock().unwrap().get(&(user, id)).cloned() {
                folder
            } else {
                return json_response(StatusCode::NOT_FOUND, Value::Null);
            }
        }
        _ => return json_response(StatusCode::NOT_FOUND, Value::Null),
    };
    json_response(StatusCode::OK, result)
}

/// Возвращает две разные строки подтверждённой истории лички.
fn draft_rows(user: &str, peer: &str) -> Value {
    json!([
        drafts::row(user, peer, drafts::SECOND, "Второй источник", "01"),
        drafts::row(user, peer, drafts::FIRST, "Первый источник 🦊", "00")
    ])
}

/// Готовит схему ответа папки, которую читает настоящий Core.
fn folder_row(id: Uuid, title: &str, kind: &str, unread: u32) -> Value {
    json!({
        "uuid": id, "title": title, "system_type": kind, "folder_items": [],
        "unread_count": unread, "created_at":"2026-11-18T12:00:00Z",
        "updated_at":"2026-11-18T12:00:00Z",
    })
}

/// Возвращает открытую конфигурацию канала с отдельной темой по умолчанию.
fn topic_channel(user: &str, encrypted: bool) -> Value {
    json!({
        "uuid": CHANNEL, "project_id": PROJECT, "user_uuid": user, "name": "Канал UI-12",
        "description":"Описание синтетического канала",
        "private": false, "is_archived": false, "default_topic_uuid": CHANNEL_DEFAULT,
        "encryption": encrypted, "notification_mode": "all_messages",
    })
}

/// Возвращает метаданные явной темы для чтения и повторной проверки перед отправкой.
fn channel_topic(user: &str, gate: TopicGate) -> Value {
    let stream = if gate == TopicGate::WrongStream {
        STREAM
    } else {
        CHANNEL
    };
    let mut row = json!({
        "uuid": CHANNEL_TOPIC, "stream_uuid": stream, "project_id": PROJECT,
        "user_uuid": user, "name": "Длинная тема", "notification_mode": "default",
    });
    if gate != TopicGate::Unknown {
        row["is_done"] = json!(gate == TopicGate::Closed);
    }
    row
}

/// Формирует подтверждённую строку истории явной темы.
fn topic_message(user: &str, author: &str, id: Uuid, created: &str, content: &str) -> Value {
    json!({
        "uuid": id, "stream_uuid": CHANNEL, "topic_uuid": CHANNEL_TOPIC,
        "user_uuid": user, "project_id": PROJECT, "author_uuid": author,
        "created_at": created, "payload": {"kind": "markdown", "content": content},
    })
}

/// Возвращает значение параметра курсора из запроса локального клиента.
fn query_value<'a>(request: &'a Request<Incoming>, name: &str) -> Option<&'a str> {
    request.uri().query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// Возвращает одну метку времени для POST и истории. Следующий POST всегда новее.
fn direct_message(id: Uuid, topic: &str, position: usize) -> Value {
    json!({
        "uuid": id, "stream_uuid": STREAM, "topic_uuid": topic, "user_uuid": USER,
        "project_id": PROJECT, "author_uuid": USER,
        "created_at": format!("2026-11-17T10:00:00.{position:06}Z"),
        "payload": {"kind": "markdown", "content": MARKER},
    })
}

/// Возвращает REST-ответ с таким же типом результата, как у рабочего сервера.
fn json_response(status: StatusCode, json: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(json.to_string())))
        .unwrap()
}

/// Дожидается снаружи сети и снова даёт GPUI обработать доставленные задачи.
fn until(
    ui: &mut VisualTestContext,
    step: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ui.run_until_parked();
        if ready(ui) {
            return;
        }
        assert!(Instant::now() < deadline, "Нет результата шага: {step}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Нажимает видимый элемент на том же тестовом окне.
fn click(ui: &mut VisualTestContext, selector: &'static str) {
    let point = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Нет элемента для клика: {selector}"))
        .center();
    ui.simulate_click(point, Modifiers::none());
}

/// Открывает контекстное меню правым кликом по отрисованному сообщению.
fn open_history_context_menu(ui: &mut VisualTestContext, selector: &'static str) {
    ui.update(|window, app| window.draw(app).clear());
    let position = ui
        .debug_bounds(selector)
        .expect("сообщение в истории")
        .center();
    ui.simulate_mouse_move(position, None, Modifiers::none());
    ui.simulate_mouse_down(position, gpui::MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(position, gpui::MouseButton::Right, Modifiers::none());
    ui.run_until_parked();
}

/// Доходит клавишей Tab до поиска, включая новые кнопки папок в общем обходе.
fn tab_to_catalog_search(client: &Entity<Client>, ui: &mut VisualTestContext) {
    for _ in 0..24 {
        if ui.update(|window, app| {
            client
                .read(app)
                .sidebar
                .read(app)
                .tested_search_focused(window, app)
        }) {
            return;
        }
        ui.simulate_keystrokes("tab");
    }
    panic!("Tab не дошёл до поиска каталога");
}

/// Создаёт запись одного входа с тем же ID, который проверяет восстановление профиля.
fn saved_account(server: &Server, user: &str, nonce: Uuid) -> AccountRecord {
    let identity = format!("{}\0{user}", server.address);
    let account_id = Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes());
    AccountRecord {
        push_login: None,
        context: OwnerContext {
            account_id: AccountId(account_id.to_string()),
            server: server.address.clone(),
            organization_id: ORGANIZATION.into(),
            project_id: PROJECT.into(),
            user_id: user.into(),
        },
        login: None,
        secret_key: format!("{account_id}:{nonce}"),
        signed_out: false,
        retired_secret_keys: vec![],
        displaced_push_logins: Vec::new(),
    }
}

/// Подключает рабочий поток к локальному серверу и отдельно сохранённому профилю.
fn start_runtime(
    profile: &std::path::Path,
    account: AccountRecord,
) -> (RuntimeClient, RuntimeEvents) {
    let ca =
        CertificateDer::from_pem_slice(include_bytes!["../../../../../tests/fixtures/tls/ca.pem"])
            .unwrap();
    RuntimeClient::start_for_test(
        profile.into(),
        account,
        Arc::new(LocalIam),
        Arc::new(LocalSecrets),
        ca.to_vec(),
    )
    .unwrap()
}

/// Показывает разные подписи двух старых входов до первого переключения между ними.
#[gpui::test]
fn legacy_account_menu_reads_both_profiles_without_switching(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release_identity, peer_identity_gate) = watch::channel(false);
    let server = Server::serve(Received {
        legacy_own_profiles: Some(LegacyOwnProfiles {
            reads: Mutex::new(Vec::new()),
            peer_identity_gate,
        }),
        ..Received::default()
    });
    let profiles = server.state.legacy_own_profiles.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let active = a.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(active),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1000.), px(700.)));
    let labels_match = |ui: &mut gpui::VisualTestContext, peer_label: &str| {
        ui.read(|app| {
            let view = client.read(app);
            let accounts = view.shell.accounts();
            accounts.len() == 2
                && accounts.iter().all(|account| {
                    let expected = if account.session.owner.user_id == USER {
                        "first@example.test"
                    } else {
                        peer_label
                    };
                    account.login.is_none() && view.known_account_label(account) == Some(expected)
                })
        })
    };
    until(
        ui,
        "имя второго входа показано до ответа IAM",
        |ui| labels_match(ui, "second"),
    );
    for _ in 0..2 {
        click(ui, "workspace-account-menu-trigger");
        assert!(ui.debug_bounds("workspace-account-menu-row-0").is_some());
        assert!(ui.debug_bounds("workspace-account-menu-row-1").is_some());
        assert!(labels_match(ui, "second"));
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
    }
    release_identity.send(true).unwrap();
    until(
        ui,
        "почта второго входа дополнила подпись",
        |ui| labels_match(ui, "second@example.test"),
    );
    ui.read(|app| {
        let view = client.read(app);
        assert_eq!(view.shell.selected().unwrap().owner.user_id, USER);
    });
    let owners = profiles.reads.lock().unwrap().clone();
    assert!(owners.contains(&USER));
    assert_eq!(owners.iter().filter(|&&owner| owner == PEER).count(), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Шапка показывает почту и присутствие. Личная карточка использует то же фото.
#[gpui::test]
fn own_avatar_is_shared_between_top_bar_and_personal_info(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        details: Some(DetailsFixture {
            profile_avatar: Some(OwnAvatarFixture {
                public_email: Some("directory@example.test"),
                iam_email: Some("iam@example.test"),
                ..OwnAvatarFixture::default()
            }),
            ..DetailsFixture::default()
        }),
        ..Received::default()
    });
    let counters = server
        .state
        .details
        .as_ref()
        .unwrap()
        .profile_avatar
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "фото, присутствие и почта этого входа отображаются в шапке",
        |ui| {
            ui.debug_bounds("workspace-profile-avatar-photo").is_some()
                && ui.debug_bounds("workspace-profile-status").is_some()
                && ui.debug_bounds("workspace-profile-email").is_some()
        },
    );
    let status = ui.debug_bounds("workspace-profile-status").unwrap();
    let email = ui.debug_bounds("workspace-profile-email").unwrap();
    let trigger = ui.debug_bounds("workspace-profile-trigger").unwrap();
    assert!(status.bottom() <= email.top());
    assert!(email.bottom() <= trigger.bottom());
    ui.read(|app| {
        let client = client.read(app);
        assert_eq!(
            client.profile_details.as_ref().unwrap().email.as_deref(),
            Some("directory@example.test"),
        );
        assert_eq!(
            client.known_account_label(&client.shell.accounts()[0]),
            Some("directory@example.test"),
        );
    });
    click(ui, "workspace-profile-trigger");
    click(ui, "profile-personal-info");
    until(
        ui,
        "то же фото отображается на странице личной информации",
        |ui| ui.debug_bounds("profile-personal-avatar-photo").is_some(),
    );
    // Помимо общего запроса аватара, корень и карточка читают свои поля справочника.
    assert!(counters.lookups.load(Ordering::SeqCst) >= 1);
    assert_eq!(counters.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Показывает профиль до ответа IAM и сохраняет более свежий статус после него.
#[gpui::test]
fn own_status_modal_posts_normalized_values_to_active_owner(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release_identity, iam_gate) = watch::channel(false);
    let server = Server::serve(Received {
        details: Some(DetailsFixture {
            profile_avatar: Some(OwnAvatarFixture {
                iam_email: Some("iam@example.test"),
                iam_gate: Some(iam_gate),
                ..OwnAvatarFixture::default()
            }),
            ..DetailsFixture::default()
        }),
        ..Received::default()
    });
    let own = server
        .state
        .details
        .as_ref()
        .unwrap()
        .profile_avatar
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "статус виден, пока ответ IAM удерживается",
        |ui| {
            own.iam_reads.load(Ordering::SeqCst) > 0
                && ui.debug_bounds("workspace-profile-status").is_some()
        },
    );
    assert!(ui.debug_bounds("workspace-profile-email").is_none());
    ui.read(|app| {
        let view = client.read(app);
        assert_eq!(view.profile_details.as_ref().unwrap().display_name, "own");
    });
    click(ui, "workspace-profile-trigger");
    click(ui, "profile-status");
    until(
        ui,
        "исходный профиль загружен перед изменением",
        |ui| ui.debug_bounds("profile-status-ready").is_some(),
    );
    click(ui, "profile-status-text");
    ui.simulate_input("  На встрече  ");
    click(ui, "profile-status-save");
    until(
        ui,
        "ответ закрывает модалку и возвращает панель",
        |ui| !ui.read(|app| client.read(app).right_panel.read(app).has_modal()),
    );
    assert_eq!(
        *own.status_updates.lock().unwrap(),
        [json!({"status":"active","emoji":null,"text":"На встрече"})],
    );
    assert!(ui.debug_bounds("profile-root-page").is_some());
    release_identity.send(true).unwrap();
    until(
        ui,
        "почта из IAM дополнила профиль",
        |ui| ui.debug_bounds("workspace-profile-email").is_some(),
    );
    ui.read(|app| {
        let client = client.read(app);
        let profile = client.profile_details.as_ref().unwrap();
        assert_eq!(profile.email.as_deref(), Some("iam@example.test"));
        assert_eq!(profile.status_label().as_deref(), Some("На встрече"));
    });
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Создаёт папку из рабочего окна и ждёт её возвращения через снимок Core.
#[gpui::test]
fn folder_creation_reaches_https_and_returns_through_the_core_snapshot(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::start();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1000.), px(740.)));
    until(
        ui,
        "панель папок активного входа",
        |ui| {
            ui.debug_bounds("folder-rail-create").is_some()
                && server.state.ready.load(Ordering::SeqCst) > 0
        },
    );
    click(ui, "folder-rail-create");
    until(ui, "форма новой папки", |ui| {
        ui.debug_bounds("folder-dialog").is_some()
    });
    ui.simulate_input("Папка проверки");
    click(ui, "folder-dialog-submit");
    until(
        ui,
        "снимок созданной папки и закрытие формы",
        |ui| {
            let id = server
                .state
                .folders
                .lock()
                .unwrap()
                .keys()
                .next()
                .map(|(_, id)| *id);
            id.is_some_and(|id| {
                ui.read(|app| {
                    let sidebar = client.read(app).sidebar.read(app);
                    !sidebar.folder_dialog().read(app).is_open() && sidebar.tested_has_folder(id)
                })
            })
        },
    );
    assert_eq!(server.state.folder_posts.load(Ordering::SeqCst), 1);
    let folders = server.state.folders.lock().unwrap();
    let ((owner, _), folder) = folders.iter().next().unwrap();
    assert_eq!(*owner, USER);
    assert_eq!(folder["title"], "Папка проверки");
}

/// Отправляет сообщение с раскрытым шорткодом в точную тему личной переписки.
#[gpui::test]
fn direct_topic_click_and_submission_preserve_exact_topic(cx: &mut TestAppContext) {
    const EXPAND: &str = "catalog-stream-expand-10000000-0000-4000-8000-000000000005";
    const SECOND_TOPIC: &str =
        "catalog-topic-10000000-0000-4000-8000-000000000005-10000000-0000-4000-8000-000000000014";

    cx.update(bind_keys);
    let server = Server::serve(Received {
        direct_topics: true,
        direct_body: Some("Привет 😄"),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "кнопка раскрытия тем личного чата",
        |ui| ui.debug_bounds(EXPAND).is_some(),
    );
    click(ui, EXPAND);
    until(
        ui,
        "дополнительная тема личного чата",
        |ui| ui.debug_bounds(SECOND_TOPIC).is_some(),
    );
    click(ui, SECOND_TOPIC);
    let topic = Uuid::parse_str(NEXT_DIRECT_TOPIC).unwrap();
    until(
        ui,
        "редактор конкретной темы личного чата",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                client
                    .shell
                    .conversation()
                    .is_some_and(|address| address.route.scope.topic_id == Some(topic))
                    && client.conversation.as_ref().is_some_and(|view| {
                        view.read(app).tested_composer().is_some_and(|composer| {
                            composer.read(app).tested_send_state(app).0 == Some(topic)
                        })
                    })
            })
        },
    );
    click(ui, "workspace-composer-editor");
    ui.update(|_, app| {
        app.write_to_clipboard(ClipboardItem::new_string("Привет :smile:".into()));
    });
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();
    click(ui, "conversation-send");
    until(
        ui,
        "сервер принял сообщение в выбранную тему",
        |_| {
            server
                .state
                .sent
                .lock()
                .unwrap()
                .first()
                .is_some_and(|(_, id)| *id == NEXT_DIRECT_TOPIC)
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Открывает чат, проверяет редактор после сужения и сохраняет черновик при повторной попытке.
#[gpui::test]
fn catalog_click_and_submission_reach_https_queue(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::start();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "каталог и готовый WSS", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some() && server.state.ready.load(Ordering::SeqCst) > 0
    });
    assert!(matches!(
        JsonAccountStore::open(profile.path()),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    // Идём от первой кнопки оболочки к меню, затем через поле поиска к строке.
    ui.update(|window, app| window.focus(&client.read(app).initial_focus));
    ui.simulate_keystrokes("tab tab enter");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert!(ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
    ui.simulate_keystrokes("escape");
    tab_to_catalog_search(&client, ui);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("Тест".to_owned())));
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();
    assert!(ui.debug_bounds("catalog-clear").is_some());
    ui.simulate_keystrokes("down enter");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    until(ui, "маршрут из каталога", |ui| {
        ui.read(|app| client.read(app).shell.conversation().is_some())
    });
    until(
        ui,
        "открытие чата и проверка темы",
        |ui| {
            ui.debug_bounds("workspace-composer-editor").is_some()
                && server.state.targets.load(Ordering::SeqCst) >= 2
        },
    );
    let row_focus = ui.update(|window, app| window.focused(app).unwrap());
    let conversation = ui.read(|app| client.read(app).conversation.as_ref().unwrap().clone());
    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    let resize_focus = ui.read(|app| client.read(app).sidebar_resize.focus().clone());
    assert!(ui.update(|window, _| resize_focus.is_focused(window)));
    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("заголовок")
    );
    press_enter(ui);
    assert!(ui.read(|app| conversation.read(app).tested_details_is_open(app)));
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("заголовок")
    );
    ui.simulate_keystrokes(if cfg!(feature = "livekit-calls") {
        "tab tab"
    } else {
        "tab"
    });
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("сведения")
    );
    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    let history_focus = ui.update(|window, app| window.focused(app).unwrap());
    assert_eq!(
        ui.update(|window, app| conversation.read(app).keyboard_focus(window, app)),
        Some("история")
    );
    assert_ne!(history_focus, row_focus);
    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    let editor_focus = ui.update(|window, app| window.focused(app).unwrap());
    assert_eq!(
        ui.update(|window, app| conversation.read(app).keyboard_focus(window, app)),
        Some("редактор")
    );
    assert_ne!(editor_focus, history_focus);
    ui.simulate_keystrokes("shift-tab");
    ui.run_until_parked();
    assert!(ui.update(|window, _| history_focus.is_focused(window)));
    ui.simulate_keystrokes("shift-tab");
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("сведения")
    );
    ui.simulate_keystrokes(if cfg!(feature = "livekit-calls") {
        "shift-tab shift-tab"
    } else {
        "shift-tab"
    });
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("заголовок")
    );
    ui.simulate_keystrokes("shift-tab");
    ui.run_until_parked();
    assert!(ui.update(|window, _| resize_focus.is_focused(window)));
    ui.simulate_keystrokes("shift-tab");
    ui.run_until_parked();
    assert!(ui.update(|window, _| row_focus.is_focused(window)));
    ui.simulate_keystrokes(if cfg!(feature = "livekit-calls") {
        "tab tab tab tab tab tab"
    } else {
        "tab tab tab tab tab"
    });
    ui.run_until_parked();
    assert!(ui.update(|window, _| editor_focus.is_focused(window)));
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.to_owned())));
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();

    // Сужаем то же окно с черновиком и убеждаемся, что отправляется тот же текст.
    for (width, height, catalog_width) in [(1440., 900., 299.), (700., 600., 280.)] {
        ui.simulate_resize(size(px(width), px(height)));
        ui.run_until_parked();
        let catalog = ui.debug_bounds("workspace-sidebar-panel").unwrap();
        let history = ui.debug_bounds("workspace-conversation-panel").unwrap();
        assert_eq!(catalog.left(), px(76.));
        assert_eq!(catalog.size.width, px(catalog_width));
        assert_eq!(history.left(), catalog.right() + px(4.));
        assert_eq!(history.right(), px(width));
        assert!(ui.read(|app| client.read(app).conversation.as_ref() == Some(&conversation)));
        assert!(ui.debug_bounds("workspace-composer-editor").is_some());
    }

    let (composer, restore_save) = ui.update(|_, app| {
        conversation.update(app, |conversation, _| conversation.fail_queue_write())
    });
    let before = ui.debug_bounds("workspace-composer-editor").unwrap();
    assert!(
        before.size.height > px(86.),
        "В 700 px нужен черновик с несколькими переносами"
    );
    ui.simulate_keystrokes("enter");
    until(ui, "пояснение сбоя записи", |ui| {
        ui.debug_bounds("conversation-send-explanation").is_some()
    });
    assert!(server.state.sent.lock().unwrap().is_empty());
    let panel = ui.debug_bounds("workspace-conversation-panel").unwrap();
    assert_eq!(panel.bottom(), px(600.));
    for selector in [
        "conversation-composer",
        "conversation-composer-field",
        "workspace-composer-editor",
        "conversation-send",
        "conversation-send-explanation",
    ] {
        let bounds = ui.debug_bounds(selector).unwrap();
        assert!(
            bounds.top() >= panel.top()
                && bounds.bottom() <= panel.bottom()
                && bounds.left() >= panel.left()
                && bounds.right() <= panel.right(),
            "После ошибки {selector} выходит за границы разговора: {bounds:?}, панель {panel:?}"
        );
    }
    assert_eq!(
        ui.debug_bounds("workspace-composer-editor")
            .unwrap()
            .size
            .height,
        before.size.height
    );
    assert!(ui.update(|window, app| {
        let composer = composer.read(app);
        composer.draft(app) == MARKER && composer.editor().focus_handle(app).is_focused(window)
    }));

    ui.update(|_, app| conversation.update(app, |conversation, _| restore_save(conversation)));
    click(ui, "conversation-send");
    until(ui, "одна отправка по HTTPS", |_| {
        !server.state.sent.lock().unwrap().is_empty()
    });
    let (accepted, topic) = server.state.sent.lock().unwrap()[0];
    assert_eq!(topic, TOPIC);
    let address = ui.read(|app| client.read(app).shell.conversation().unwrap().clone());
    until(
        ui,
        "подтверждённая история без записи ожидания",
        |_| {
            let address = address.clone();
            futures::executor::block_on(runtime.request(move |services| async move {
                let owner = &address.route.owner;
                let scope = address.route.scope;
                let generation = address.generation;
                let pending = services.sync.outbox(owner, generation, scope)?;
                let windows = services.sync.history_windows(owner, generation, scope)?;
                Ok::<_, workspace_core::sync::SyncError>(
                    pending.is_empty()
                        && windows
                            .iter()
                            .any(|window| window.messages.iter().any(|row| row.id == accepted)),
                )
            }))
            .is_ok_and(|result| result.unwrap_or(false))
        },
    );
    assert_eq!(server.state.sent.lock().unwrap().len(), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
    assert!(JsonAccountStore::open(profile.path()).is_ok());
}

/// Проверяет смену правил и темы лички между открытием редактора и постановкой сообщения.
#[gpui::test]
fn direct_destination_change_requires_manual_recheck_before_enqueue(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::start();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(700.), px(600.)));
    until(
        ui,
        "готовы каталог и WSS для лички",
        |ui| ui.debug_bounds(CHAT_ROW).is_some() && server.state.ready.load(Ordering::SeqCst) > 0,
    );
    click(ui, CHAT_ROW);

    let topic = |ui: &VisualTestContext| {
        ui.read(|app| {
            client.read(app).conversation.as_ref().and_then(|view| {
                view.read(app)
                    .tested_composer()?
                    .read(app)
                    .tested_send_state(app)
                    .0
            })
        })
    };
    until(
        ui,
        "проверена исходная тема лички",
        |ui| topic(ui) == Some(TOPIC.parse().unwrap()),
    );
    let address = ui.read(|app| client.read(app).shell.conversation().unwrap().clone());
    let composer = ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .tested_composer()
            .unwrap()
            .clone()
    });
    let refocus = |ui: &mut VisualTestContext| click(ui, "workspace-composer-editor");
    refocus(ui);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.into())));
    ui.simulate_keystrokes("secondary-v");

    for direct_gate in [
        &server.state.direct_encrypted,
        &server.state.direct_topic_changed,
    ] {
        direct_gate.store(true, Ordering::SeqCst);
        refocus(ui);
        press_enter(ui);
        until(
            ui,
            "под историей предложена ручная сверка цели",
            |ui| topic(ui).is_none() && ui.debug_bounds("conversation-send-retry").is_some(),
        );

        // Пока цель не перепроверена, даже следующий Enter не пишет снимок.
        assert!(ui.read(|app| {
            let view = client.read(app).conversation.as_ref().unwrap();
            view.read(app).history_and_editor_focus(app).1.is_some()
        }));
        press_enter(ui);
        assert_eq!(
            ui.read(|app| composer.read(app).draft(app).to_owned()),
            MARKER
        );
        let route = address.clone();
        let pending = futures::executor::block_on(runtime.request(move |services| async move {
            services
                .sync
                .outbox(&route.route.owner, route.generation, route.route.scope)
        }))
        .unwrap()
        .unwrap();
        assert!(pending.is_empty());
        assert!(server.state.sent.lock().unwrap().is_empty());

        server.state.direct_encrypted.store(false, Ordering::SeqCst);
        click(ui, "conversation-send-retry");
        until(
            ui,
            "ручная сверка подтвердила текущую тему",
            |ui| topic(ui) == Some(server.state.direct_topic().parse().unwrap()),
        );
        assert!(server.state.sent.lock().unwrap().is_empty());
    }

    refocus(ui);
    press_enter(ui);
    until(
        ui,
        "новое нажатие отправило исходный текст в новую тему",
        |_| !server.state.sent.lock().unwrap().is_empty(),
    );
    let (public_id, accepted_topic) = server.state.sent.lock().unwrap()[0];
    assert_eq!(accepted_topic, NEXT_DIRECT_TOPIC);
    wait_topic_confirmation(&runtime, ui, &address, public_id);
    assert_eq!(server.state.sent.lock().unwrap().len(), 1);

    // Временный сбой после подтверждения лички оставляет снимок для фоновой отправки.
    server
        .state
        .direct_unavailable
        .store(true, Ordering::SeqCst);
    refocus(ui);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.into())));
    ui.simulate_keystrokes("secondary-v");
    press_enter(ui);
    until(
        ui,
        "черновик записан в очередь при временном сбое",
        |ui| {
            let route = address.clone();
            let waiting =
                futures::executor::block_on(runtime.request(move |services| async move {
                    services
                        .sync
                        .outbox(&route.route.owner, route.generation, route.route.scope)
                }))
                .unwrap()
                .unwrap();
            waiting.len() == 1
                && waiting[0].status == workspace_core::storage::DeliveryStatus::Waiting
                && waiting[0].snapshot.topic_id.to_string() == NEXT_DIRECT_TOPIC
                && waiting[0].snapshot.body.markdown() == Some(MARKER)
                && ui.read(|app| composer.read(app).draft(app).is_empty())
        },
    );
    assert_eq!(server.state.sent.lock().unwrap().len(), 1);

    // Возвращаем доступ, одновременно меняя тему по умолчанию для будущих сообщений.
    server
        .state
        .direct_topic_changed
        .store(false, Ordering::SeqCst);
    server
        .state
        .direct_unavailable
        .store(false, Ordering::SeqCst);
    until(
        ui,
        "сохранённый снимок отправлен в исходную тему",
        |_| server.state.sent.lock().unwrap().len() == 2,
    );
    let (offline_public_id, offline_topic) = server.state.sent.lock().unwrap()[1];
    assert_ne!(offline_public_id, public_id);
    assert_eq!(offline_topic, NEXT_DIRECT_TOPIC);
    wait_topic_confirmation(&runtime, ui, &address, offline_public_id);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Находит реальную кнопку по текущему снимку аккаунтов, без предположения об их порядке.
fn click_account_button(client: &Entity<Client>, ui: &mut VisualTestContext, account: &AccountId) {
    let index = ui.read(|app| {
        client
            .read(app)
            .shell
            .accounts()
            .iter()
            .position(|row| &row.session.owner.account_id == account)
            .expect("В переключателе нет подготовленного аккаунта")
    });
    let selector = ["workspace-account-0", "workspace-account-1"][index];
    let button = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Нет кнопки аккаунта с индексом {index}"));
    ui.simulate_click(button.center(), Modifiers::none());
}

/// Переключает аккаунт и ждёт тестовую строку, когда сценарий уже загрузил общий каталог.
fn click_account(client: &Entity<Client>, ui: &mut VisualTestContext, account: &AccountId) {
    click_account_button(client, ui, account);
    until(
        ui,
        "клик переключает аккаунт и подставляет его каталог",
        |ui| {
            ui.read(|app| {
                let shell = &client.read(app).shell;
                shell
                    .selected()
                    .is_some_and(|row| &row.owner.account_id == account)
                    && shell.selected_catalog().is_some()
            }) && ui.debug_bounds(CHAT_ROW).is_some()
        },
    );
}

/// Передаёт нажатие и отпускание Enter. Кнопки подтверждают действие на отпускании.
fn press_enter(ui: &mut VisualTestContext) {
    ui.simulate_keystrokes("enter");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
}

/// Проверяет чтение явной темы и открытие редактора с доступной отправкой.
fn topic_ready(
    client: &Entity<Client>,
    ui: &mut VisualTestContext,
    step: &str,
) -> ConversationAddress {
    let topic = CHANNEL_TOPIC.parse().unwrap();
    until(ui, step, |ui| {
        ui.read(|app| {
            client
                .read(app)
                .conversation
                .as_ref()
                .is_some_and(|screen| {
                    let screen = screen.read(app);
                    screen.has_access()
                        && screen.tested_composer().is_some_and(|view| {
                            view.read(app).tested_send_state(app) == (Some(topic), false)
                        })
                })
        }) && ui
            .debug_bounds("history-message-00000000-0000-0000-0000-000000000054")
            .is_some()
            && ui.debug_bounds("workspace-composer-editor").is_some()
    });
    let address = ui.read(|app| client.read(app).shell.conversation().unwrap().clone());
    assert_eq!(address.route.scope.stream_id.to_string(), CHANNEL);
    assert_eq!(address.route.scope.topic_id, Some(topic));
    address
}

/// Ждёт ровно одну закреплённую строку по публичному UUID и пустую очередь.
fn wait_topic_confirmation(
    runtime: &RuntimeClient,
    ui: &mut VisualTestContext,
    address: &ConversationAddress,
    id: Uuid,
) {
    until(
        ui,
        "одно сообщение в истории и пустая очередь",
        |_| {
            let address = address.clone();
            futures::executor::block_on(runtime.request(move |services| async move {
                let owner = &address.route.owner;
                let generation = address.generation;
                let scope = address.route.scope;
                let pending = services.sync.outbox(owner, generation, scope)?;
                let windows = services.sync.history_windows(owner, generation, scope)?;
                let occurrences = windows
                    .iter()
                    .flat_map(|window| &window.messages)
                    .filter(|row| row.id == id)
                    .count();
                Ok::<_, workspace_core::sync::SyncError>(pending.is_empty() && occurrences == 1)
            }))
            .is_ok_and(|result| result.unwrap_or(false))
        },
    );
}

/// Проверяет доступ к профилю, точную тему, закрытие и фокус через обычный Client.
#[gpui::test]
fn conversation_details_stay_with_the_verified_route(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (live, _) = broadcast::channel(8);
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        details: Some(DetailsFixture {
            live: Mutex::new(Some(live.clone())),
            omit_stream_user: AtomicBool::new(true),
            ..DetailsFixture::default()
        }),
        ..Received::default()
    });
    let details = server.state.details.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id.clone();
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "открыты оба синтетических входа",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );

    click(ui, CHAT_ROW);
    until(ui, "личка доступна и видна", |ui| {
        ui.debug_bounds("workspace-composer-editor").is_some()
    });
    let first = ui.read(|app| client.read(app).conversation.as_ref().unwrap().clone());
    let peer = PEER.parse().unwrap();
    let chat_avatars_ready = |ui: &mut VisualTestContext| {
        ui.read(|app| {
            let (heading, history) = first.read(app).tested_chat_avatars(peer, app);
            heading.is_some() && heading == history
        })
    };
    until(
        ui,
        "шапка и история получили общий аватар",
        chat_avatars_ready,
    );
    click(ui, "workspace-top-bar-calendar");
    assert_eq!(
        ui.read(|app| first.read(app).tested_chat_avatars(peer, app)),
        (None, None)
    );
    click(ui, "workspace-top-bar-chats");
    until(
        ui,
        "аватары вернулись в показанный разговор",
        chat_avatars_ready,
    );
    let composer = ui.read(|app| first.read(app).tested_composer().unwrap().clone());
    click(ui, "workspace-composer-editor");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.into())));
    ui.simulate_keystrokes("secondary-v shift-tab pageup");
    ui.run_until_parked();
    assert_eq!(
        ui.update(|window, app| first.read(app).keyboard_focus(window, app)),
        Some("история")
    );
    let (anchor, before) = ui.read(|app| {
        let view = first.read(app);
        (DETAILS_FIRST_ROW + 1..DETAILS_LAST_ROW - 1)
            .filter_map(|number| {
                let id = Uuid::from_u128(number);
                Some((id, view.tested_details_row_y(id)?))
            })
            .min_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .expect("В середине истории нужна видимая опора")
    });

    click(ui, DETAILS_TRIGGER);
    until(
        ui,
        "старый ответ стрима не подтверждает владельца",
        |ui| ui.debug_bounds("conversation-details-error").is_some(),
    );
    details.omit_stream_user.store(false, Ordering::SeqCst);
    click(ui, "conversation-details-retry");
    until(
        ui,
        "аккаунт A видит проверенный профиль собеседника",
        |ui| ui.debug_bounds("conversation-details-peer").is_some(),
    );
    until(
        ui,
        "панель, шапка и история используют одно декодированное фото",
        |ui| {
            ui.read(|app| {
                let view = first.read(app);
                let avatar = view.tested_details_avatar(app);
                avatar.is_some() && view.tested_chat_avatars(peer, app) == (avatar, avatar)
            })
        },
    );
    assert_eq!(details.avatar_fetches.load(Ordering::SeqCst), 1);
    let profile_reads = details.user_reads(USER, PEER);
    assert_eq!(profile_reads, 2); // Снимок панели и первое чтение аватара по UUID.
    ui.read(|app| {
        first.read(app).tested_details(app, |details| {
            let Some(SidebarDetails::Peer(peer)) = details else {
                panic!("Ожидался профиль собеседника");
            };
            let profile = &peer.profile;
            assert_eq!(profile.display_name, "Собеседник A");
            assert_eq!(profile.email.as_deref(), Some("peer@fixture.test"));
            assert_eq!(
                profile.presence,
                Some(workspace_core::directory::ProfilePresence::Idle)
            );
        })
    });
    ui.read(|app| {
        let y = first
            .read(app)
            .tested_details_row_y(anchor)
            .expect("Опора видна рядом с панелью");
        assert!(
            (y - before).abs() <= 1.,
            "Опора {anchor} сдвинулась: {before} → {y}"
        );
    });
    let panel = ui.debug_bounds(DETAILS_PANEL).unwrap();
    assert_eq!(panel.size.width, px(315.));
    assert!(ui.debug_bounds("conversation-chat").unwrap().right() < panel.left());
    assert_eq!(
        ui.update(|window, app| first.read(app).tested_details_focus(window, app)),
        Some("закрыть")
    );
    click(ui, "workspace-profile-trigger");
    click(ui, "profile-settings");
    assert!(ui.debug_bounds("profile-settings-page").is_some());
    assert!(!ui.read(|app| first.read(app).tested_details_is_open(app)));
    click(ui, "profile-back");
    click(ui, "profile-close");
    assert!(ui.read(|app| first.read(app).tested_details_is_open(app)));
    assert_eq!(details.user_reads(USER, PEER), profile_reads);
    assert_eq!(
        ui.update(|window, app| first.read(app).tested_details_focus(window, app)),
        Some("закрыть")
    );
    click(ui, "details-profile-copy-1");
    ui.run_until_parked();
    assert_eq!(
        ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()))
            .as_deref(),
        Some("peer@fixture.test")
    );
    assert!(ui.debug_bounds("details-profile-copied-1").is_some());
    ui.simulate_keystrokes("escape");
    until(ui, "Escape закрыл панель", |ui| {
        !ui.read(|app| first.read(app).tested_details_is_open(app))
    });
    assert_eq!(
        ui.update(|window, app| first.read(app).tested_details_focus(window, app)),
        Some("сведения")
    );
    ui.read(|app| assert_eq!(composer.read(app).draft(app), MARKER));

    let stream_reads = server.state.targets.load(Ordering::SeqCst);
    press_enter(ui);
    until(
        ui,
        "личка открывает сохранённую карточку",
        |ui| {
            ui.read(|app| {
                first.read(app).tested_details(app, |details| {
                    matches!(details, Some(SidebarDetails::Peer(_)))
                })
            })
        },
    );
    until(
        ui,
        "повторное открытие рисует фото из кэша core",
        |ui| ui.read(|app| first.read(app).tested_details_avatar(app).is_some()),
    );
    assert_eq!(details.avatar_fetches.load(Ordering::SeqCst), 1);
    assert_eq!(details.user_reads(USER, PEER), profile_reads);
    assert_eq!(server.state.targets.load(Ordering::SeqCst), stream_reads);

    let previous_avatar = ui
        .read(|app| first.read(app).tested_details_avatar(app))
        .unwrap();
    let avatar_updated = json!({
        "schema_version":1, "uuid":Uuid::new_v4(), "epoch_generation":"local", "epoch_version":2,
        "project_id":PROJECT, "user_uuid":USER, "object_type":"user", "action":"updated",
        "payload": {"kind":"user.updated", "uuid":PEER, "avatar":format!("urn:image:{AVATAR_REPLACEMENT}")},
    });
    assert!(live.send(RecoverySignal::Event(avatar_updated)).is_ok());
    until(
        ui,
        "панель, шапка и история отобразили новый файл из подписки Core",
        |ui| {
            ui.read(|app| {
                let view = first.read(app);
                let avatar = view.tested_details_avatar(app);
                avatar.is_some_and(|id| id != previous_avatar)
                    && view.tested_chat_avatars(peer, app) == (avatar, avatar)
            })
        },
    );
    assert_eq!(details.avatar_fetches.load(Ordering::SeqCst), 2);
    assert_eq!(details.user_reads(USER, PEER), profile_reads);

    let profile_updated = json!({
        "schema_version":1, "uuid":Uuid::new_v4(), "epoch_generation":"local", "epoch_version":3,
        "project_id":PROJECT, "user_uuid":USER, "object_type":"user", "action":"updated",
        "payload": {"kind":"user.updated", "uuid":PEER, "username":"peer",
                    "first_name":"Профиль после события", "status":"active", "avatar":null},
    });
    assert!(live.send(RecoverySignal::Event(profile_updated)).is_ok());
    until(
        ui,
        "событие обновляет открытую карточку без повторного GET",
        |ui| {
            // GPUI может хранить границы карточки от первого открытия.
            ui.read(|app| first.read(app).tested_details(app, |details| matches!(
                details,
                Some(SidebarDetails::Peer(peer)) if peer.profile.display_name == "Профиль после события"
            )))
        },
    );
    until(
        ui,
        "после удаления фото панель, шапка и история рисуют инициалы",
        |ui| {
            ui.read(|app| {
                let view = first.read(app);
                view.tested_details_avatar(app).is_none()
                    && view.tested_chat_avatars(peer, app) == (None, None)
            })
        },
    );
    assert_eq!(details.user_reads(USER, PEER), profile_reads);

    click(ui, "workspace-profile-trigger");
    click(ui, "profile-settings");
    click(ui, "profile-close");
    assert!(ui.read(|app| first.read(app).tested_details_is_open(app)));
    click(ui, "conversation-details-close");
    ui.read(|app| {
        assert!(!first.read(app).tested_details_is_open(app));
        first
            .read(app)
            .tested_details(app, |details| assert!(details.is_none()));
    });
    assert_eq!(
        ui.update(|window, app| first.read(app).tested_details_focus(window, app)),
        Some("сведения")
    );
    click(ui, "workspace-profile-trigger");
    click_account(&client, ui, &b_id);
    assert!(ui.read(|app| client.read(app).conversation.is_none()));
    ui.read(|app| assert!(client.read(app).right_panel.read(app).is_empty()));
    let reads_before = details.user_reads(PEER, USER);
    let (release, unblock) = watch::channel(false);
    *details.unblock.lock().unwrap() = Some(unblock);
    click(ui, CHAT_ROW);
    until(
        ui,
        "личка B использует другой аккаунт",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .conversation
                    .as_ref()
                    .is_some_and(|view| view.read(app).has_access())
            })
        },
    );
    click(ui, DETAILS_TRIGGER);
    until(
        ui,
        "сервер удерживает профиль B",
        |_| details.user_reads(PEER, USER) > reads_before,
    );
    click_account(&client, ui, &a_id);
    click(ui, CHAT_ROW);
    until(
        ui,
        "личка A снова получила доступ",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .conversation
                    .as_ref()
                    .is_some_and(|view| view.read(app).has_access())
            })
        },
    );
    click(ui, DETAILS_TRIGGER);
    release.send_replace(true);
    until(
        ui,
        "поздний профиль B не подменяет карточку A",
        |ui| {
            ui.read(|app| client.read(app).conversation.as_ref().is_some_and(|view| {
            view.read(app).tested_details(app, |details| matches!(
                details,
                Some(SidebarDetails::Peer(peer)) if peer.profile.display_name == "Профиль после события"
            ))
        }))
        },
    );
    click_account(&client, ui, &b_id);
    click(ui, CHAT_ROW);
    until(
        ui,
        "личка B снова получила доступ",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .conversation
                    .as_ref()
                    .is_some_and(|view| view.read(app).has_access())
            })
        },
    );
    click(ui, DETAILS_TRIGGER);
    until(
        ui,
        "токен B запросил своего собеседника",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).tested_details(app, |details| matches!(
                details,
                Some(SidebarDetails::Peer(peer)) if peer.profile.display_name == "Собеседник B"
            ))
                })
            })
        },
    );
    click(ui, "workspace-profile-trigger");
    ui.simulate_resize(size(px(700.), px(600.)));
    ui.run_until_parked();
    click(ui, CHANNEL_CHEVRON);
    ui.run_until_parked();
    click(ui, CHANNEL_TOPIC_ROW);
    let _ = topic_ready(&client, ui, "в B открылась выбранная тема, панель закрыта");
    let topic = ui.read(|app| client.read(app).conversation.as_ref().unwrap().clone());
    ui.read(|app| {
        let client = client.read(app);
        let key = crate::gpui_client::right_panel::PanelKey {
            scope: crate::gpui_client::right_panel::Scope::Account(
                client.shell.selected().unwrap().clone(),
            ),
            id: "profile-root".into(),
        };
        assert!(client.right_panel.read(app).is_active(&key));
    });
    let route_focus = ui.update(|window, app| window.focused(app));
    click(ui, "profile-close");
    ui.update(|window, _| {
        if let Some(focus) = route_focus {
            window.focus(&focus);
        }
    });
    ui.read(|app| assert!(client.read(app).right_panel.read(app).is_empty()));
    assert!(!ui.read(|app| topic.read(app).tested_details_is_open(app)));
    let chat_before = ui.debug_bounds("conversation-chat").unwrap();
    let composer_before = ui.debug_bounds("workspace-composer-editor").unwrap();
    for _ in 0..8 {
        ui.simulate_keystrokes("tab");
        if ui
            .update(|window, app| topic.read(app).tested_details_focus(window, app))
            .is_some()
        {
            break;
        }
    }
    assert_eq!(
        ui.update(|window, app| topic.read(app).tested_details_focus(window, app)),
        Some("заголовок")
    );
    press_enter(ui);
    until(
        ui,
        "сведения относятся к выбранной, а не к теме по умолчанию",
        |ui| ui.debug_bounds("conversation-details-topic").is_some(),
    );
    ui.read(|app| {
        topic.read(app).tested_details(app, |details| {
            let Some(SidebarDetails::Channel(channel)) = details else {
                panic!("Ожидались сведения канала");
            };
            assert_eq!(channel.name, "Канал UI-12");
            assert_eq!(
                channel.description.as_deref(),
                Some("Описание синтетического канала")
            );
            assert!(
                channel
                    .topics
                    .iter()
                    .any(|row| row.id.to_string() == CHANNEL_TOPIC
                        && row.name == "Длинная тема"
                        && !row.done)
            );
            assert_eq!(channel.members.len(), 1);
            assert!(channel.can_add_members);
        })
    });
    assert!(
        ui.debug_bounds("conversation-details-topic-summary")
            .is_some()
    );
    assert!(
        ui.debug_bounds("details-topic-unread-10000000-0000-4000-8000-000000000008")
            .is_some()
    );
    assert_eq!(ui.debug_bounds("conversation-chat").unwrap(), chat_before);
    assert_eq!(
        ui.debug_bounds("workspace-composer-editor").unwrap(),
        composer_before
    );
    let panel = ui.debug_bounds(DETAILS_PANEL).unwrap();
    assert_eq!(panel.right(), chat_before.right());
    assert!(panel.left() >= chat_before.left());
    ui.simulate_keystrokes("tab shift-tab");
    assert_eq!(
        ui.update(|window, app| topic.read(app).tested_details_focus(window, app)),
        Some("закрыть"),
    );
    click(ui, "details-summary-toggle");
    assert_eq!(
        ui.read(|app| topic.read(app).tested_details_summary_expanded()),
        Some(false)
    );
    click(ui, "details-summary-toggle");
    assert_eq!(
        ui.read(|app| topic.read(app).tested_details_summary_expanded()),
        Some(true)
    );
    click(ui, "conversation-details-close");
    assert!(!ui.read(|app| topic.read(app).tested_details_is_open(app)));

    let reads = details.channel_requests.load(Ordering::SeqCst);
    press_enter(ui);
    until(
        ui,
        "канал тоже восстанавливает карточку из кэша",
        |ui| {
            ui.read(|app| {
                topic.read(app).tested_details(app, |details| {
                    matches!(details, Some(SidebarDetails::Channel(_)))
                })
            })
        },
    );
    assert_eq!(details.channel_requests.load(Ordering::SeqCst), reads);

    click(ui, "details-notification-muted");
    until(
        ui,
        "настройка канала обновляется после подтверждения HTTP",
        |ui| {
            details.notifications_muted.load(Ordering::SeqCst) && ui.read(|app| {
                topic.read(app).tested_details(app, |details| matches!(
                    details,
                    Some(SidebarDetails::Channel(channel))
                        if channel.notification_mode == workspace_core::messenger::details::StreamNotificationMode::Muted
                ))
            })
        },
    );
    ui.simulate_resize(size(px(1440.), px(900.)));
    ui.run_until_parked();
    let topic_position = ui.debug_bounds(CHANNEL_SECOND_TOPIC_ROW).unwrap().center();
    ui.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Right,
        position: topic_position,
        ..Default::default()
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("details-topic-menu").is_some());
    click(ui, "details-topic-notification-follow");
    until(
        ui,
        "контекстное меню меняет уведомления указанной темы",
        |ui| {
            details.topic_followed.load(Ordering::SeqCst)
            && ui.read(|app| topic.read(app).tested_details(app, |snapshot| matches!(
                snapshot,
                Some(SidebarDetails::Channel(channel)) if channel.topics.iter().any(|row|
                    row.id.to_string() == CHANNEL_DEFAULT &&
                    row.notification_mode == workspace_core::messenger::details::TopicNotificationMode::Follow
                )
            )))
        },
    );
    let reads = details.channel_requests.load(Ordering::SeqCst);
    click(ui, CHANNEL_SECOND_TOPIC_ROW);
    until(
        ui,
        "переход на другую тему сохраняет панель того же канала",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    let view = view.read(app);
                    view.address()
                        .route
                        .scope
                        .topic_id
                        .is_some_and(|id| id.to_string() == CHANNEL_DEFAULT)
                        && view.tested_details(app, |details| {
                            matches!(details, Some(SidebarDetails::Channel(_)))
                        })
                })
            })
        },
    );
    assert_eq!(details.channel_requests.load(Ordering::SeqCst), reads);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет профиль из состава, приглашение, удаление и права разных участников.
#[gpui::test]
fn sidebar_members_offer_only_allowed_actions_and_refresh_after_changes(cx: &mut TestAppContext) {
    use crate::gpui_client::conversation::ContactPanel;
    use gpui::{ScrollDelta, ScrollWheelEvent, point};
    use workspace_core::messenger::details::{ChannelSidebar, StreamRole};

    cx.update(bind_keys);
    let (live, _) = broadcast::channel(8);
    let server = Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        details: Some(DetailsFixture {
            live: Mutex::new(Some(live.clone())),
            membership: Some(ChannelMembership::default()),
            ..DetailsFixture::default()
        }),
        ..Received::default()
    });
    let membership = server
        .state
        .details
        .as_ref()
        .unwrap()
        .membership
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let b_id = b.context.account_id.clone();
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let (runtime, events) = start_runtime(profile.path(), a.clone());
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a.context.account_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "сокеты A и B готовы", |ui| {
        server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHANNEL_ROW).is_some()
    });
    click(ui, CHANNEL_CHEVRON);
    ui.run_until_parked();
    click(ui, CHANNEL_TOPIC_ROW);
    let address = topic_ready(&client, ui, "владелец читает тему");
    click(ui, DETAILS_TRIGGER);
    let channel_matches = |ui: &mut VisualTestContext,
                           matches: &dyn Fn(&ChannelSidebar) -> bool| {
        ui.read(|app| {
            client.read(app).conversation.as_ref().is_some_and(|view| {
                view.read(app).tested_details(app, |details| match details {
                    Some(SidebarDetails::Channel(channel)) => matches(channel),
                    _ => false,
                })
            })
        })
    };
    // Участники идут после вложений и тем. Доводим нужное действие до видимой части панели.
    let click_member_action = |ui: &mut VisualTestContext, selector| {
        let panel = ui
            .debug_bounds(DETAILS_PANEL)
            .expect("Открыты сведения канала");
        let target = ui
            .debug_bounds(selector)
            .expect("Отрисовано действие участника");
        let position = panel.center();
        ui.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), position.y - target.center().y)),
            ..Default::default()
        });
        ui.run_until_parked();
        let shown = ui
            .debug_bounds(selector)
            .expect("Отрисовано действие после прокрутки");
        assert!(
            panel.contains(&shown.center()),
            "Действие {selector} вне панели"
        );
        click(ui, selector);
    };
    until(
        ui,
        "владелец видит обе привязки и право приглашения",
        |ui| {
            channel_matches(ui, &|channel| {
                channel.members.len() == 2
                    && channel.can_add_members
                    && channel
                        .members
                        .iter()
                        .any(|member| member.role == StreamRole::Owner)
                    && channel.members.iter().all(|member| member.can_remove)
            })
        },
    );
    click_member_action(ui, "details-add-members");
    let panel_with_dialog = ui.debug_bounds(DETAILS_PANEL).unwrap();
    assert!(ui.debug_bounds("details-member-picker-dialog").is_some());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.debug_bounds("details-member-picker-dialog").is_none());
    assert_eq!(ui.debug_bounds(DETAILS_PANEL), Some(panel_with_dialog));
    press_enter(ui);
    until(
        ui,
        "приглашение предлагает нового сотрудника",
        |ui| ui.debug_bounds(PICK_INVITEE).is_some(),
    );
    click(ui, "details-member-picker-query");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("коллега".into())));
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();
    click(ui, PICK_INVITEE);
    click(ui, "details-member-picker-submit");
    until(
        ui,
        "выбранный пользователь отправлен на сервер",
        |_| membership.invited.load(Ordering::SeqCst),
    );
    until(
        ui,
        "подтверждённый POST добавляет привязку в панель",
        |ui| channel_matches(ui, &|channel| channel.members.len() == 3),
    );
    until(
        ui,
        "подтверждённое приглашение закрывает диалог",
        |ui| ui.read(|app| !client.read(app).right_panel.read(app).has_modal()),
    );

    let active_contact = |app: &gpui::App| {
        client
            .read(app)
            .right_panel
            .read(app)
            .tested_active_view::<ContactPanel>()
    };
    let profile_closed = |ui: &mut VisualTestContext| ui.read(|app| active_contact(app).is_none());
    let profile_open = |ui: &mut VisualTestContext| {
        ui.read(|app| {
            active_contact(app).is_some_and(|view| {
                view.read(app).tested_profile(app).is_some_and(|profile| {
                    profile.display_name == "Новый коллега"
                        && profile.email.as_deref() == Some(INVITEE_EMAIL)
                })
            })
        }) && ui.debug_bounds("catalog-contact-panel").is_some()
            && ui.debug_bounds("conversation-details-peer").is_some()
            && ui
                .debug_bounds("conversation-details-peer-presence")
                .is_some()
    };
    click_member_action(ui, INVITEE_PROFILE_ROW);
    until(ui, "клик открывает карточку приглашённого", profile_open);
    assert_eq!(
        topic_ready(&client, ui, "история и редактор видны рядом с карточкой"),
        address
    );
    click(ui, "details-profile-copy-1");
    assert_eq!(
        ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()))
            .as_deref(),
        Some(INVITEE_EMAIL)
    );
    ui.simulate_keystrokes("escape");
    until(
        ui,
        "Escape возвращает состав канала",
        |ui| profile_closed(ui) && ui.debug_bounds(INVITEE_PROFILE_ROW).is_some(),
    );
    // Возврат в сведения восстанавливает фокус на строке, открывшей профиль.
    press_enter(ui);
    until(ui, "Enter открывает карточку из строки", profile_open);
    assert_eq!(
        topic_ready(&client, ui, "Enter сохраняет открытую тему"),
        address
    );
    ui.simulate_keystrokes("escape");
    until(
        ui,
        "состав снова доступен для фокуса",
        |ui| profile_closed(ui) && ui.debug_bounds(INVITEE_PROFILE_ROW).is_some(),
    );
    membership.invitee_unavailable.store(true, Ordering::SeqCst);
    press_enter(ui);
    until(
        ui,
        "404 показывает недоступность профиля",
        |ui| {
            ui.debug_bounds("catalog-contact-profile-unavailable")
                .is_some()
        },
    );
    assert!(ui.read(|app| {
        active_contact(app).is_some_and(|view| view.read(app).tested_profile(app).is_none())
    }));
    ui.simulate_keystrokes("escape");
    until(
        ui,
        "после ошибки снова виден состав",
        |ui| profile_closed(ui) && ui.debug_bounds(REMOVE_INVITEE).is_some(),
    );
    membership
        .invitee_unavailable
        .store(false, Ordering::SeqCst);

    click_member_action(ui, REMOVE_INVITEE);
    until(
        ui,
        "владелец удаляет другого участника",
        |ui| {
            !membership.invited.load(Ordering::SeqCst)
                && channel_matches(ui, &|channel| channel.members.len() == 2)
        },
    );
    assert!(profile_closed(ui));

    membership.invited.store(true, Ordering::SeqCst);
    let member_joined = json!({
        "schema_version":1, "uuid":Uuid::new_v4(), "epoch_generation":"local", "epoch_version":2,
        "project_id":PROJECT, "user_uuid":USER, "object_type":"stream_binding", "action":"created",
        "payload": {"kind":"stream_bindings.created", "uuid":CHANNEL, "project_id":PROJECT,
                    "items":[{"uuid":INVITEE_BINDING,"project_id":PROJECT,"stream_uuid":CHANNEL,
                              "user_uuid":INVITEE,"role":"member"}]},
    });
    assert!(live.send(RecoverySignal::Event(member_joined)).is_ok());
    until(
        ui,
        "событие состава обновляет открытую панель",
        |ui| channel_matches(ui, &|channel| channel.members.len() == 3),
    );

    let (release_invitee, gate) = watch::channel(false);
    *membership.invitee_gate.lock().unwrap() = Some(gate);
    click_member_action(ui, INVITEE_PROFILE_ROW);
    until(
        ui,
        "сервер удерживает запрос открытой карточки A",
        |ui| {
            membership.invitee_waiting.load(Ordering::SeqCst)
                && ui.read(|app| {
                    active_contact(app)
                        .is_some_and(|view| view.read(app).tested_profile(app).is_none())
                })
        },
    );
    click_account(&client, ui, &b_id);
    assert!(profile_closed(ui));
    *membership.invitee_gate.lock().unwrap() = None;
    release_invitee.send_replace(true);
    ui.run_until_parked();
    click(ui, CHANNEL_CHEVRON);
    ui.run_until_parked();
    click(ui, CHANNEL_TOPIC_ROW);
    let _ = topic_ready(&client, ui, "участник B читает тему");
    click(ui, DETAILS_TRIGGER);
    until(
        ui,
        "участник B может снять только собственную привязку",
        |ui| {
            channel_matches(ui, &|channel| {
                channel.members.len() == 3
                    && !channel.can_add_members
                    && channel
                        .members
                        .iter()
                        .all(|member| member.can_remove == member.is_self)
            })
        },
    );
    assert!(profile_closed(ui));
    click_member_action(ui, INVITEE_PROFILE_ROW);
    until(
        ui,
        "участник без права удаления может открыть профиль",
        profile_open,
    );
    ui.simulate_keystrokes("escape");
    until(
        ui,
        "участник вернулся из карточки к составу",
        |ui| profile_closed(ui) && ui.debug_bounds(LEAVE_CHANNEL).is_some(),
    );
    click_member_action(ui, LEAVE_CHANNEL);
    until(
        ui,
        "выход закрывает историю и панель B",
        |ui| {
            membership.left.load(Ordering::SeqCst)
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        let view = view.read(app);
                        !view.has_access() && !view.tested_details_is_open(app)
                    })
                })
        },
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проходит мышью и клавиатурой два входа, читает тему и проверяет доставку без дублей.
#[gpui::test]
fn explicit_topic_accepts_mouse_and_keyboard_in_each_account(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::start_with_topic();
    let acceptance = server.state.topic.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id.clone();
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "готовы два WSS и каталог", |ui| {
        server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHANNEL_ROW).is_some()
    });

    click_account(&client, ui, &b_id);
    click(ui, CHANNEL_CHEVRON);
    ui.run_until_parked();
    click(ui, CHANNEL_TOPIC_ROW);
    let mouse_address = topic_ready(&client, ui, "мышь открыла историю темы и редактор B");
    assert_eq!(mouse_address.route.owner.account_id, b_id);
    assert_eq!(
        ui.debug_bounds("workspace-conversation-panel")
            .unwrap()
            .right(),
        px(1440.)
    );
    click(ui, "workspace-composer-editor");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.to_owned())));
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();
    click(ui, "conversation-send");
    until(ui, "единственный POST от B", |_| {
        !acceptance.sent.lock().unwrap().is_empty()
    });
    let mouse_id = {
        let posts = acceptance.sent.lock().unwrap();
        assert_eq!(posts[0].author, PEER);
        posts[0].id
    };
    wait_topic_confirmation(&runtime, ui, &mouse_address, mouse_id);

    ui.simulate_resize(size(px(700.), px(600.)));
    ui.update(|window, app| window.focus(&client.read(app).initial_focus));
    ui.simulate_keystrokes("tab tab tab");
    press_enter(ui);
    assert!(ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
    let target_first = ui.read(|app| {
        client.read(app).shell.accounts()[0]
            .session
            .owner
            .account_id
            == a_id
    });
    ui.simulate_keystrokes(if target_first { "up" } else { "down" });
    press_enter(ui);
    until(ui, "клавиатура переключила A", |ui| {
        ui.read(|app| {
            client
                .read(app)
                .shell
                .selected()
                .is_some_and(|s| s.owner.account_id == a_id)
        }) && ui.debug_bounds(CHANNEL_ROW).is_some()
    });
    tab_to_catalog_search(&client, ui);
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("Длинная тема".into())));
    ui.simulate_keystrokes("secondary-v");
    ui.run_until_parked();
    assert!(ui.debug_bounds("catalog-clear").is_some());
    assert!(ui.debug_bounds(CHANNEL_TOPIC_ROW).is_some());
    ui.simulate_keystrokes("down");
    ui.run_until_parked();
    press_enter(ui);
    until(
        ui,
        "Enter открыл маршрут явной темы A",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .shell
                    .conversation()
                    .is_some_and(|address| {
                        address.route.owner.account_id == a_id
                            && address.route.scope.topic_id == Some(CHANNEL_TOPIC.parse().unwrap())
                    })
            })
        },
    );
    let key_address = topic_ready(&client, ui, "клавиатура открыла историю темы и редактор A");
    assert_eq!(key_address.route.owner.account_id, a_id);
    assert_eq!(
        ui.debug_bounds("workspace-conversation-panel")
            .unwrap()
            .right(),
        px(700.)
    );
    ui.simulate_keystrokes("tab");
    assert!(ui.update(|window, app| client.read(app).sidebar_resize.focus().is_focused(window)));
    ui.simulate_keystrokes("tab");
    let conversation = ui.read(|app| client.read(app).conversation.as_ref().unwrap().clone());
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("заголовок")
    );
    ui.simulate_keystrokes(if cfg!(feature = "livekit-calls") {
        "tab tab"
    } else {
        "tab"
    });
    assert_eq!(
        ui.update(|window, app| conversation.read(app).tested_details_focus(window, app)),
        Some("сведения")
    );
    ui.simulate_keystrokes("tab");
    assert_eq!(
        ui.update(|window, app| conversation.read(app).keyboard_focus(window, app)),
        Some("история")
    );
    ui.simulate_keystrokes("tab");
    assert_eq!(
        ui.update(|window, app| conversation.read(app).keyboard_focus(window, app)),
        Some("редактор")
    );
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.to_owned())));
    ui.simulate_keystrokes("secondary-v");
    press_enter(ui);
    until(ui, "единственный POST от A", |_| {
        acceptance.sent.lock().unwrap().len() >= 2
    });
    let key_id = {
        let posts = acceptance.sent.lock().unwrap();
        assert_eq!(posts[1].author, USER);
        posts[1].id
    };
    assert_ne!(mouse_id, key_id);
    wait_topic_confirmation(&runtime, ui, &key_address, key_id);
    assert_eq!(acceptance.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Закрывает тему после открытия редактора и проверяет также отказ для сохранённых записей.
#[gpui::test]
fn explicit_topic_is_rechecked_before_queue_and_before_post(cx: &mut TestAppContext) {
    use workspace_core::storage::{DeliveryStatus, SendBlock};

    cx.update(bind_keys);
    let server = Server::start_with_topic();
    let acceptance = server.state.topic.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(700.), px(600.)));
    until(ui, "WSS и каталог", |ui| {
        server.state.ready.load(Ordering::SeqCst) > 0 && ui.debug_bounds(CHANNEL_ROW).is_some()
    });
    click(ui, CHANNEL_CHEVRON);
    ui.run_until_parked();
    click(ui, CHANNEL_TOPIC_ROW);
    let address = topic_ready(&client, ui, "до закрытия видны история темы и редактор");
    *acceptance.gate.lock().unwrap() = TopicGate::Closed;
    click(ui, "workspace-composer-editor");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(MARKER.to_owned())));
    ui.simulate_keystrokes("secondary-v");
    press_enter(ui);
    until(
        ui,
        "пояснение отказа перед записью",
        |ui| {
            ui.read(|app| {
                let screen = client.read(app).conversation.as_ref().unwrap().read(app);
                let composer = screen.tested_composer().unwrap().read(app);
                composer.tested_send_state(app).0.is_none() && composer.draft(app) == MARKER
            }) && ui.debug_bounds("conversation-send-retry").is_some()
        },
    );
    let route = address.clone();
    let entries = futures::executor::block_on(runtime.request(move |services| async move {
        services
            .sync
            .outbox(&route.route.owner, route.generation, route.route.scope)
    }))
    .unwrap()
    .unwrap();
    assert!(entries.is_empty());
    assert_eq!(acceptance.attempts.load(Ordering::SeqCst), 0);

    // Имитируем запись, созданную, когда контекст ещё разрешал отправку.
    for (gate, expected) in [
        (
            TopicGate::Closed,
            DeliveryStatus::Blocked(SendBlock::AccessLost),
        ),
        (
            TopicGate::Encrypted,
            DeliveryStatus::Blocked(SendBlock::EncryptionUnavailable),
        ),
        (TopicGate::WrongStream, DeliveryStatus::Rejected(None)),
        (TopicGate::Unknown, DeliveryStatus::Rejected(None)),
    ] {
        *acceptance.gate.lock().unwrap() = gate;
        let route = address.clone();
        let id = futures::executor::block_on(runtime.request(move |services| async move {
            services
                .sync
                .prepare_send(
                    &route.route.owner,
                    route.generation,
                    route.route.scope.stream_id,
                    route.route.scope.topic_id.unwrap(),
                    MARKER.to_owned(),
                )
                .map(|record| record.public_id)
        }))
        .unwrap()
        .unwrap();
        until(
            ui,
            "очередь подтверждает отказ по этому UUID",
            |_| {
                let route = address.clone();
                futures::executor::block_on(runtime.request(move |services| async move {
                    let entries = services.sync.outbox(
                        &route.route.owner,
                        route.generation,
                        route.route.scope,
                    )?;
                    Ok::<_, workspace_core::sync::SyncError>(
                        entries.iter().any(|entry| {
                            entry.snapshot.public_id == id && entry.status == expected
                        }),
                    )
                }))
                .is_ok_and(|result| result.unwrap_or(false))
            },
        );
        assert_eq!(acceptance.attempts.load(Ordering::SeqCst), 0);
    }
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Удерживает первый ответ A до возврата из B и проверяет видимые строки и поколение открытия.
#[gpui::test]
fn late_history_keeps_the_reopened_account_conversation(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (server, release) = Server::start_with_delayed_history();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id;
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(780.), px(560.)));
    until(
        ui,
        "оба сохранённых входа начали WSS, каталог A показан",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );

    click(ui, CHAT_ROW);
    let delayed = server.state.delayed.as_ref().unwrap();
    until(
        ui,
        "сервер удерживает первый ответ истории A",
        |_| delayed.requested.load(Ordering::SeqCst),
    );
    // Тест держит старый экран живым: так можно дождаться, что ответ действительно дошёл до него.
    let first = ui.read(|app| client.read(app).conversation.as_ref().unwrap().clone());
    let first_address = ui.read(|app| first.read(app).address().clone());
    assert_eq!(
        first_address.route.owner.account_id, a_id,
        "первый разговор открыт в A"
    );

    click_account(&client, ui, &b_id);
    click(ui, CHAT_ROW);
    until(
        ui,
        "история B показала строку B",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    let view = view.read(app);
                    view.address().route.owner.account_id == b_id
                        && view.message_visible_for_test(PEER_ROW)
                })
            })
        },
    );

    click_account(&client, ui, &a_id);
    click(ui, CHAT_ROW);
    until(
        ui,
        "повторное открытие A показало свежую строку",
        |ui| {
            ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    let view = view.read(app);
                    view.address().route.owner.account_id == a_id
                        && view.message_visible_for_test(FRESH_ROW)
                })
            })
        },
    );
    let current = ui.read(|app| {
        client
            .read(app)
            .conversation
            .as_ref()
            .unwrap()
            .read(app)
            .address()
            .clone()
    });
    assert_eq!(
        current.route, first_address.route,
        "снова открыт тот же разговор A"
    );
    assert_eq!(
        current.generation, first_address.generation,
        "между открытиями вход A не менялся"
    );
    assert_ne!(
        current.revision, first_address.revision,
        "ревизия открытия A должна измениться"
    );
    assert!(
        !ui.read(|app| first.read(app).has_access()),
        "ответ первого открытия A ещё удерживается сервером"
    );

    release
        .send(())
        .expect("локальный сервер всё ещё ждёт выдачи ответа A");
    until(
        ui,
        "первый ответ A дошёл до прежнего экрана",
        |ui| ui.read(|app| first.read(app).has_access()),
    );
    ui.read(|app| {
        let client = client.read(app);
        let visible = client
            .conversation
            .as_ref()
            .expect("повторное открытие A должно остаться в окне")
            .read(app);
        assert_eq!(
            visible.address(),
            &current,
            "поздний ответ не должен изменить адрес экрана"
        );
        assert!(
            visible.message_visible_for_test(FRESH_ROW),
            "поздний ответ затмил свежую строку {FRESH_ROW}"
        );
        assert!(
            !visible.message_visible_for_test(OLD_ROW),
            "поздняя строка {OLD_ROW} попала в новое открытие A"
        );
    });
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean,
        "останавливаем фон после обоих ответов"
    );
}

/// Ждёт наблюдаемое состояние хранилища через штатную фоновую работу.
async fn wait_storage(step: &str, mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(TIMEOUT, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Не дождались шага: {step}"));
}

/// Проверяет реальный отказ по WSS, новый курсор и продолжение без потери данных A.
#[tokio::test]
async fn local_wss_recovers_pruned_cursor_and_changed_epoch() {
    for changed_epoch in [false, true] {
        let server = Server::start_with_recovery(changed_epoch);
        let recovery = server.state.recovery.as_ref().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let a = saved_account(&server, USER, Uuid::nil());
        let b = saved_account(&server, PEER, PEER.parse().unwrap());
        let owner_a = a.context.clone();
        let owner_b = b.context.clone();
        JsonAccountStore::open(profile.path())
            .unwrap()
            .save(&b)
            .unwrap();
        let (runtime, _events) = start_runtime(profile.path(), a);
        runtime.ready().await.unwrap();
        let storage = Storage::open(profile.path().join("messenger.sqlite3")).unwrap();
        wait_storage("оба исходных WSS и счётчики", || {
            server.state.ready.load(Ordering::SeqCst) == 2
                && storage.unread(&owner_a).unwrap() == Some(4)
                && storage.unread(&owner_b).unwrap() == Some(6)
        })
        .await;
        let original_a = owner_a.clone();
        runtime
            .request(move |services| async move {
                let generation = services
                    .auth
                    .snapshot()
                    .into_iter()
                    .find(|s| s.context == original_a)
                    .unwrap()
                    .generation;
                let mut cursor = services
                    .sync
                    .cursor(&original_a, SOURCE_ID)
                    .unwrap()
                    .unwrap();
                cursor.epoch_version += 1;
                services
                    .sync
                    .apply(
                        &original_a,
                        generation,
                        SOURCE_ID,
                        Event::MessageCreated {
                            read: None,
                            cursor,
                            message: StoredMessage {
                                id: PEER_ROW.to_string(),
                                body: MessageBody::Markdown("Данные A".into()),
                            },
                            placement: None,
                            metadata: None,
                        },
                    )
                    .unwrap();
            })
            .await
            .unwrap();
        let cursor_a = storage.cursor(&owner_a, SOURCE_ID).unwrap();
        recovery.incoming(OLD_ROW, 7);
        wait_storage("сообщение B до сброса", || {
            storage
                .message(&owner_b, &OLD_ROW.to_string())
                .unwrap()
                .is_some()
                && storage.unread(&owner_b).unwrap() == Some(7)
        })
        .await;

        recovery.reject();
        let (epoch, base, _) = recovery.baseline(PEER);
        wait_storage(
            "B получил новую позицию и переподключился",
            || {
                server.state.ready.load(Ordering::SeqCst) >= 3
                    && storage
                        .cursor(&owner_b, SOURCE_ID)
                        .unwrap()
                        .is_some_and(|c| c.epoch_generation == epoch && c.epoch_version == base)
                    && storage
                        .message(&owner_b, &OLD_ROW.to_string())
                        .unwrap()
                        .is_none()
                    && storage.unread(&owner_b).unwrap() == Some(7)
            },
        )
        .await;

        recovery.incoming(FRESH_ROW, 8);
        wait_storage(
            "новое сообщение B записано после восстановления",
            || {
                storage
                    .message(&owner_b, &FRESH_ROW.to_string())
                    .unwrap()
                    .is_some()
                    && storage.unread(&owner_b).unwrap() == Some(8)
            },
        )
        .await;
        if changed_epoch {
            recovery.event(
                3,
                "message",
                "updated",
                json!({
                    "kind":"message.updated","uuid":FRESH_ROW,
                    "payload":{"kind":"markdown","content":"Обновлённая строка"},
                }),
            );
            wait_storage("правка B после смены эпохи", || {
                storage
                    .message(&owner_b, &FRESH_ROW.to_string())
                    .unwrap()
                    .is_some_and(|row| row.body.markdown() == Some("Обновлённая строка"))
            })
            .await;
            recovery.event(
                4,
                "message",
                "deleted",
                json!({"kind":"message.deleted","uuid":FRESH_ROW}),
            );
            wait_storage(
                "удаление B после смены эпохи",
                || {
                    storage
                        .message(&owner_b, &FRESH_ROW.to_string())
                        .unwrap()
                        .is_none()
                },
            )
            .await;
            recovery.event(5, "message", "created", json!({
                "kind":"message.created","uuid":OLD_ROW,"source_name":"native",
                "is_own":false,"read":false,"author_uuid":USER,"stream_uuid":STREAM,"topic_uuid":TOPIC,
                "payload":{"kind":"markdown","content":"Другая строка"},
            }));
            wait_storage(
                "другая строка B перед отзывом",
                || {
                    storage
                        .message(&owner_b, &OLD_ROW.to_string())
                        .unwrap()
                        .is_some()
                },
            )
            .await;
            recovery.event(
                6,
                "stream",
                "deleted",
                json!({"kind":"stream.deleted","uuid":STREAM}),
            );
            wait_storage(
                "отзыв доступа очищает историю B",
                || {
                    storage
                        .message(&owner_b, &OLD_ROW.to_string())
                        .unwrap()
                        .is_none()
                },
            )
            .await;
        }
        assert_eq!(storage.cursor(&owner_a, SOURCE_ID).unwrap(), cursor_a);
        assert_eq!(storage.unread(&owner_a).unwrap(), Some(4));
        assert!(
            storage
                .message(&owner_a, &PEER_ROW.to_string())
                .unwrap()
                .is_some()
        );
        assert_eq!(runtime.shutdown().await, RuntimeExit::Clean);
    }
}
