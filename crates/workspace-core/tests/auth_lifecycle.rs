//! Проверяет жизненный цикл авторизации и фоновой синхронизации без настоящего сервера.
//! Сначала идут подмены хранилищ, часов и IAM, затем сценарии входа, обновления токенов и чтения событий.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::Context;
use std::thread;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::{StreamExt, executor::block_on, task::noop_waker_ref};
use tokio::sync::{mpsc as async_mpsc, oneshot};
use workspace_core::auth::{
    AccountRecord, AccountStore, Auth, AuthError, Clock, IamClient, IamError, IamProject, IamToken,
    JsonAccountStore, SecretStore, Service, SessionRecoveryControl, SessionStatus, StoreError,
};
use workspace_core::context::{AccountId, OwnerContext, SessionGeneration};
use workspace_core::notification_target::{NotificationTarget, NotificationTargetError};
use workspace_core::runtime::{EventSource, EventStream, Runtime, SourceError, SourceSession};
use workspace_core::storage::{
    Cursor, HistoryMetadata, HistoryScope, HistoryTime, Message, MessageBody, MessagePlacement,
    Storage,
};
use workspace_core::sync::{
    ApplyOutcome, AvatarUpdate, Event, Sync as EventSync, SyncChange, SyncUpdate,
};

#[path = "support/background_baseline.rs"]
mod background_baseline;
#[path = "support/calendar.rs"]
mod calendar;
#[path = "support/catalog_revocation.rs"]
mod catalog_revocation;
#[path = "support/direct_history.rs"]
mod direct_history;
#[path = "support/mail.rs"]
mod mail;
#[path = "support/message_actions.rs"]
mod message_actions;
#[path = "support/read_boundary.rs"]
mod read_boundary;

const SERVER: &str = "https://workspace.test";

/// Обновляет окно и даёт рабочему процессу только адрес ответа, уже сохранённого для нужного входа.
#[test]
fn key_service_sync_emits_scoped_durable_placement_without_notification() {
    use uuid::Uuid;
    use workspace_core::{
        messenger::SOURCE_ID,
        storage::{
            HistoryEdge, HistoryMessage, HistoryMetadata, HistoryPageEdges, HistoryPageTarget,
            HistoryScope, HistoryTime, KeyResponseTarget, KeyServicePayload, MessagePlacement,
        },
    };

    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("recipient");
    let generation = fixture.auth.snapshot()[0].generation;
    let storage = Arc::new(Storage::in_memory().unwrap());
    let sync = EventSync::new(fixture.auth.clone(), storage.clone());
    let mut updates = sync.subscribe();
    let [stream, topic, public, key, request, device] = [(); 6].map(|()| Uuid::new_v4());
    let message = Message {
        id: public.to_string(),
        body: MessageBody::KeyService {
            canonical_id: None,
            payload: KeyServicePayload::Reject(KeyResponseTarget {
                key_uuid: key,
                request_message_uuid: request,
                sender_device_id: "old-device".into(),
                recipient_device_id: device.to_string(),
            }),
        },
    };
    let cursor = Cursor {
        epoch_generation: "key-service".into(),
        epoch_version: 1,
    };
    let event = Event::MessageCreated {
        read: None,
        cursor: cursor.clone(),
        message: message.clone(),
        placement: Some(MessagePlacement {
            stream_id: stream.to_string(),
            topic_id: topic.to_string(),
        }),
        metadata: Some(HistoryMetadata {
            native_source: None,
            author_id: Some(Uuid::new_v4()),
            created_at: HistoryTime::parse("2026-01-01T10:00:00Z").unwrap(),
            updated_at: None,
        }),
    };
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, event.clone())
            .unwrap(),
        ApplyOutcome::Applied
    );
    let scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(topic),
    };
    assert_eq!(
        updates.try_recv().unwrap().change,
        SyncChange::HistoryMessageCreated {
            scope,
            message_id: public
        }
    );
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: owner.clone(),
            generation,
            change: SyncChange::KeyServiceMessage {
                scope,
                message_id: public,
                key_id: key,
                recipient_device_id: device.to_string(),
            },
        }
    );
    assert_eq!(storage.cursor(&owner, SOURCE_ID).unwrap(), Some(cursor));
    assert_eq!(
        storage.message(&owner, &message.id).unwrap(),
        Some(message.clone())
    );
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, event).unwrap(),
        ApplyOutcome::Duplicate
    );
    assert!(matches!(
        updates.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    // REST сохранил второй отказ прежде, чем рабочий процесс получил тот же WS-курсор.
    let [next_public, stream, topic] = [(); 3].map(|()| Uuid::new_v4());
    let next_scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(topic),
    };
    let metadata = HistoryMetadata {
        native_source: None,
        author_id: Some(Uuid::new_v4()),
        created_at: HistoryTime::parse("2026-01-01T10:01:00Z").unwrap(),
        updated_at: None,
    };
    let row = HistoryMessage {
        starred: None,
        read: None,
        reactions: Vec::new(),
        id: next_public,
        stream_id: stream,
        topic_id: topic,
        metadata: metadata.clone(),
        body: message.body,
    };
    let guard = sync
        .prepare_history_page(&owner, generation, next_scope, HistoryPageTarget::New)
        .unwrap()
        .unwrap();
    sync.save_history_page(
        guard,
        std::slice::from_ref(&row),
        HistoryPageEdges::New {
            older: HistoryEdge::End,
            newer: HistoryEdge::End,
        },
    )
    .unwrap();
    let service = Event::MessageCreated {
        read: None,
        cursor: Cursor {
            epoch_generation: "key-service".into(),
            epoch_version: 2,
        },
        message: Message {
            id: next_public.to_string(),
            body: row.body,
        },
        placement: Some(MessagePlacement {
            stream_id: stream.to_string(),
            topic_id: topic.to_string(),
        }),
        metadata: Some(metadata),
    };
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, service.clone())
            .unwrap(),
        ApplyOutcome::Applied
    );
    assert_eq!(
        updates.try_recv().unwrap().change,
        SyncChange::KeyServiceMessage {
            scope: next_scope,
            message_id: next_public,
            key_id: key,
            recipient_device_id: device.to_string(),
        }
    );
    assert_eq!(
        sync.apply(&owner, generation, SOURCE_ID, service).unwrap(),
        ApplyOutcome::Duplicate
    );
    assert!(matches!(
        updates.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    let page = sync
        .key_service_responses(&owner, generation, device, None)
        .unwrap();
    assert!(page.next.is_none());
    assert_eq!(
        page.responses
            .iter()
            .map(|hint| (
                hint.scope,
                hint.response_id,
                hint.request_id,
                hint.canonical_id
            ))
            .collect::<Vec<_>>(),
        [
            (scope, public, request, None),
            (next_scope, next_public, request, None)
        ]
    );
    assert!(
        sync.key_service_responses(&owner, generation, Uuid::new_v4(), None)
            .unwrap()
            .responses
            .is_empty()
    );
}

/// Без подтверждённого происхождения не сохраняет маркер и оставляет прежний обычный черновик.
#[test]
fn unverified_draft_never_persists_unclosed_reply_or_purges_old_text() {
    use uuid::Uuid;
    use workspace_core::storage::{
        DraftReplies, DraftReply, DraftScope, DraftWriteOutcome, PlaintextDraft,
    };

    let fixture = Fixture::new(|_, _| unreachable!());
    let user = Uuid::new_v4().to_string();
    let owner = fixture.login(&user);
    let generation = fixture.auth.snapshot()[0].generation;
    let storage = Arc::new(Storage::in_memory().unwrap());
    let sync = EventSync::new(fixture.auth.clone(), storage.clone());
    let scope = DraftScope {
        stream_id: Uuid::new_v4(),
        topic_id: Uuid::new_v4(),
    };
    let access = storage.prepare_draft_access(&owner, scope).unwrap();
    let ordinary = PlaintextDraft {
        id: Uuid::new_v4(),
        version: 1,
        markdown: "before selecting protected text".into(),
        replies: None,
    };
    assert_eq!(
        sync.save_draft(&owner, generation, &access, &ordinary)
            .unwrap(),
        DraftWriteOutcome::Saved
    );
    let tab = Uuid::new_v4();
    let protected = PlaintextDraft {
        version: 2,
        replies: Some(DraftReplies {
            active: tab,
            tabs: vec![DraftReply {
                id: tab,
                message_id: Uuid::new_v4(),
                fragment: None,
                answer: ":::still in progress".into(),
                creation: 1,
            }],
        }),
        ..ordinary.clone()
    };
    assert!(
        sync.save_draft(&owner, generation, &access, &protected)
            .is_err()
    );
    assert!(
        storage
            .read_plaintext_draft(&access, Some(ordinary.id))
            .unwrap()
            == Some(ordinary.clone())
    );
    let mut updates = sync.subscribe();
    assert!(
        sync.prepare_send(
            &owner,
            generation,
            scope.stream_id,
            scope.topic_id,
            ":::not prepared".into()
        )
        .is_err()
    );
    assert!(matches!(
        updates.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    fixture.auth.logout(&owner.account_id).unwrap();
    let again = fixture.login(&user);
    assert_eq!(again, owner);
    let next = fixture.auth.snapshot()[0].generation;
    assert_ne!(generation, next);
    assert!(
        sync.save_draft(&owner, generation, &access, &ordinary)
            .is_err()
    );
    assert_eq!(
        sync.save_draft(&owner, next, &access, &ordinary).unwrap(),
        DraftWriteOutcome::Unchanged
    );
}

/// Не даёт старой активации выдать или принять ключ после повторного входа того же пользователя.
#[test]
fn key_exchange_rejects_stale_login_before_network_or_key_io() {
    use uuid::Uuid;
    use workspace_core::messenger::{
        MessengerSource,
        encryption::{
            ChatKeyAddress, ChatKeyStore, EncryptionSession, GroupKey, KeyStoreError,
            MessageEncryption,
            key_exchange::{KeyExchange, KeyExchangeError, KeyRequestOutcome, KeyRequestTarget},
        },
    };

    /// Любое чтение или изменение ключа в устаревшей сессии считается ошибкой теста.
    struct UnreachableKeys;
    impl ChatKeyStore for UnreachableKeys {
        /// Запрещает чтение ключа старым входом.
        fn load(&self, _: &ChatKeyAddress) -> Result<Option<GroupKey>, KeyStoreError> {
            panic!("a stale login read a group key")
        }

        /// Запрещает запись ключа старым входом.
        fn save(&self, _: &ChatKeyAddress, _: &GroupKey) -> Result<(), KeyStoreError> {
            panic!("a stale login saved a group key")
        }

        /// Запрещает удаление ключа старым входом.
        fn remove(&self, _: &ChatKeyAddress) -> Result<(), KeyStoreError> {
            panic!("a stale login removed a group key")
        }
    }

    let fixture = Fixture::new(|_, _| unreachable!());
    let user = Uuid::new_v4().to_string();
    let owner = fixture.login(&user);
    let generation = fixture.auth.snapshot()[0].generation;
    let encryption = Arc::new(MessageEncryption::new(Arc::new(UnreachableKeys)));
    let activation = encryption
        .select_session(Some(EncryptionSession {
            owner: owner.clone(),
            generation,
            device_id: Uuid::new_v4(),
        }))
        .unwrap();
    let sync = Arc::new(EventSync::new(
        fixture.auth.clone(),
        Arc::new(Storage::in_memory().unwrap()),
    ));
    let exchange = KeyExchange::new(Arc::new(MessengerSource::new().unwrap()), sync, encryption);
    fixture.auth.logout(&owner.account_id).unwrap();
    assert_eq!(fixture.login(&user), owner);
    let target = KeyRequestTarget {
        stream_id: Uuid::new_v4(),
        topic_id: Uuid::new_v4(),
        key_id: Uuid::new_v4(),
    };
    let request_id = Uuid::new_v4();
    assert!(matches!(
        block_on(exchange.respond_to_key_request(
            &activation,
            target,
            request_id,
            KeyRequestOutcome::Granted
        )),
        Err(KeyExchangeError::Auth(AuthError::SessionUnavailable))
    ));
    assert!(matches!(
        block_on(exchange.apply_key_response(&activation, target, Uuid::new_v4())),
        Err(KeyExchangeError::Auth(AuthError::SessionUnavailable))
    ));
}

/// Хранилища аккаунтов и секретов в памяти с управляемыми сбоями.
#[derive(Default)]
struct MemoryStores {
    accounts: Mutex<HashMap<AccountId, AccountRecord>>, // Записи аккаунтов по локальному идентификатору.
    secrets: Mutex<HashMap<String, String>>,            // Токены по ключам защищённого хранилища.
    fail_account_save: AtomicBool, // Признак, что запись аккаунта должна завершиться ошибкой.
    fail_secret_save: AtomicBool,  // Признак, что запись секрета должна завершиться ошибкой.
    fail_secret_remove: AtomicBool, // Признак, что удаление секрета должно завершиться ошибкой.
    before_secret_save: Mutex<Option<RecoveryGate>>, // Даёт тесту проверить границу перед записью секрета.
}

impl AccountStore for MemoryStores {
    /// Возвращает копии всех сохранённых тестовых аккаунтов.
    fn load(&self) -> Result<Vec<AccountRecord>, StoreError> {
        Ok(self.accounts.lock().unwrap().values().cloned().collect())
    }

    /// Сохраняет тестовый аккаунт или имитирует ошибку записи.
    fn save(&self, record: &AccountRecord) -> Result<(), StoreError> {
        if self.fail_account_save.swap(false, Ordering::SeqCst) {
            return Err(StoreError);
        }
        self.accounts
            .lock()
            .unwrap()
            .insert(record.context.account_id.clone(), record.clone());
        Ok(())
    }

    /// Удаляет тестовый аккаунт по идентификатору.
    fn remove(&self, account_id: &AccountId) -> Result<(), StoreError> {
        self.accounts.lock().unwrap().remove(account_id);
        Ok(())
    }
}

impl SecretStore for MemoryStores {
    /// Возвращает копию секрета из памяти, если ключ существует.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }

    /// Сохраняет секрет в памяти или имитирует ошибку записи.
    fn save(&self, key: &str, token: &str) -> Result<(), StoreError> {
        if let Some(gate) = self.before_secret_save.lock().unwrap().take() {
            gate.hold();
        }
        if self.fail_secret_save.swap(false, Ordering::SeqCst) {
            return Err(StoreError);
        }
        self.secrets
            .lock()
            .unwrap()
            .insert(key.to_owned(), token.to_owned());
        Ok(())
    }

    /// Удаляет секрет из памяти или имитирует ошибку очистки.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        if self.fail_secret_remove.swap(false, Ordering::SeqCst) {
            return Err(StoreError);
        }
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Часы, которые тест может двигать без ожидания.
struct TestClock(Mutex<Instant>); // Текущий момент тестовых часов.

impl TestClock {
    /// Переводит тестовые часы вперёд на заданное число секунд.
    fn advance(&self, seconds: u64) {
        *self.0.lock().unwrap() += Duration::from_secs(seconds);
    }
}

impl Clock for TestClock {
    /// Возвращает текущий момент тестовых часов.
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

/// Правило ответа тестового IAM по токену обновления и номеру вызова.
type RefreshResponse = dyn Fn(&str, usize) -> Result<IamToken, IamError> + Send + Sync;

/// Необязательные ID организации из двух ответов тестового IAM.
struct OrganizationClaims {
    listed: Option<&'static str>,   // ID из списка доступных проектов.
    selected: Option<&'static str>, // ID из токена выбранного проекта.
}

/// Подмена IAM с предсказуемым входом и настраиваемым обновлением.
struct TestIam {
    refreshes: AtomicUsize,                   // Счётчик запросов на обновление.
    selections: AtomicUsize,                  // Счётчик готовых ответов на выбор проекта.
    response: Box<RefreshResponse>,           // Функция, которая задаёт ответ на обновление.
    organizations: Mutex<OrganizationClaims>, // ID организации для запросов выбора проекта.
}

impl IamClient for TestIam {
    /// Использует переданный адрес как есть для тестового сервера.
    fn normalize_server(&self, server: &str) -> Result<String, IamError> {
        Ok(server.to_owned())
    }

    /// Возвращает заготовленный токен для указанного пользователя.
    fn login(
        &self,
        _server: &str,
        user: &str,
        _password: &str,
        _otp: Option<&str>,
    ) -> Result<IamToken, IamError> {
        Ok(IamToken {
            access_token: user.to_owned(),
            refresh_token: Some(user.to_owned()),
            expires_in: Duration::from_secs(120),
            user_id: user.to_owned(),
            project_id: None,
            organization_id: None,
        })
    }

    /// Возвращает список проектов, доступных в тесте.
    fn projects(&self, _server: &str, _token: &str) -> Result<Vec<IamProject>, IamError> {
        Ok(vec![IamProject {
            id: "project".into(),
            name: "Project".into(),
            organization_id: self.organizations.lock().unwrap().listed.map(str::to_owned),
        }])
    }

    /// Выдаёт заготовленный токен с выбранным проектом.
    fn select_project(
        &self,
        server: &str,
        token: &str,
        project: &str,
    ) -> Result<IamToken, IamError> {
        let access = if server == SERVER { "sign-in" } else { token };
        let mut issued = project_token(token, access, None);
        issued.project_id = Some(project.into());
        issued.organization_id = self
            .organizations
            .lock()
            .unwrap()
            .selected
            .map(str::to_owned);
        self.selections.fetch_add(1, Ordering::SeqCst);
        Ok(issued)
    }

    /// Считает вызов и возвращает ответ из сценария теста.
    fn refresh(&self, _server: &str, token: &str) -> Result<IamToken, IamError> {
        let attempt = self.refreshes.fetch_add(1, Ordering::SeqCst) + 1;
        (self.response)(token, attempt)
    }
}

/// Создаёт тестовый токен с указанным владельцем и секретами.
fn project_token(user: &str, access: &str, refresh: Option<&str>) -> IamToken {
    IamToken {
        access_token: access.into(),
        refresh_token: refresh.map(str::to_owned),
        expires_in: Duration::from_secs(120),
        user_id: user.into(),
        project_id: Some("project".into()),
        organization_id: Some("org".into()),
    }
}

/// Готовый набор зависимостей и авторизации для одного теста.
struct Fixture {
    iam: Arc<TestIam>,         // Подмена сервера, которая считает обновления.
    stores: Arc<MemoryStores>, // Хранилища аккаунтов и секретов в памяти.
    clock: Arc<TestClock>,     // Часы, которыми управляет тест.
    auth: Auth,                // Авторизация с тестовыми зависимостями.
}

impl Fixture {
    /// Создаёт окружение с заданным ответом на запрос обновления.
    fn new(
        response: impl Fn(&str, usize) -> Result<IamToken, IamError> + Send + Sync + 'static,
    ) -> Self {
        let iam = Arc::new(TestIam {
            refreshes: AtomicUsize::new(0),
            selections: AtomicUsize::new(0),
            response: Box::new(response),
            organizations: Mutex::new(OrganizationClaims {
                listed: Some("org"),
                selected: Some("org"),
            }),
        });
        let stores = Arc::new(MemoryStores::default());
        let clock = Arc::new(TestClock(Mutex::new(Instant::now())));
        let auth = Auth::with_clock(iam.clone(), stores.clone(), stores.clone(), clock.clone());
        Self {
            iam,
            stores,
            clock,
            auth,
        }
    }

    /// Имитирует перезапуск авторизации с теми же сохранёнными данными.
    fn restart(&self) -> Auth {
        Auth::with_clock(
            self.iam.clone(),
            self.stores.clone(),
            self.stores.clone(),
            self.clock.clone(),
        )
    }

    /// Открывает тот же профиль с настоящими файлами и прежним тестовым секретным хранилищем.
    fn open_json_auth(&self, directory: &std::path::Path) -> Auth {
        Auth::new(
            self.iam.clone(),
            Arc::new(JsonAccountStore::open(directory).unwrap()),
            self.stores.clone(),
        )
    }

    /// Проходит оба шага входа и возвращает контекст тестового пользователя.
    fn login(&self, user: &str) -> OwnerContext {
        self.login_at(SERVER, user)
    }

    /// Создаёт сессию для указанного адреса тестового сервера.
    fn login_at(&self, server: &str, user: &str) -> OwnerContext {
        let attempt = self
            .auth
            .begin_login(server, user, "password", None)
            .unwrap();
        self.auth.complete_login(attempt.id, "project").unwrap()
    }
}

/// Восстанавливает выбранный аккаунт из профиля и отклоняет запись со старым контекстом.
#[test]
fn preferred_account_survives_restart_and_requires_active_generation() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "restored", None)));
    let auth = fixture.open_json_auth(directory.path());
    let a = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (a, generation_a) = auth
        .complete_login_with_generation(a.id, "project")
        .unwrap();
    let b = auth.begin_login(SERVER, "b", "password", None).unwrap();
    let (b, generation_b) = auth
        .complete_login_with_generation(b.id, "project")
        .unwrap();
    auth.save_preferred_account(&a, generation_a).unwrap();
    auth.save_preferred_account(&b, generation_b).unwrap();

    let mut wrong_owner = a.clone();
    wrong_owner.project_id = "another-project".to_owned();
    assert_eq!(
        auth.save_preferred_account(&wrong_owner, generation_a),
        Err(AuthError::SessionUnavailable)
    );
    let next_a = auth.begin_login(SERVER, "a", "password", None).unwrap();
    auth.complete_login(next_a.id, "project").unwrap();
    assert_eq!(
        auth.save_preferred_account(&a, generation_a),
        Err(AuthError::SessionUnavailable)
    );
    drop(auth);

    let auth = fixture.open_json_auth(directory.path());
    assert_eq!(
        auth.preferred_account().unwrap(),
        Some(b.account_id.clone())
    );
    block_on(auth.restore()).unwrap();
    let restored = auth
        .snapshot()
        .into_iter()
        .find(|session| session.context == b)
        .unwrap();
    assert_eq!(restored.status, SessionStatus::Active);
    auth.logout_generation(&b, restored.generation).unwrap();
    assert_eq!(
        auth.save_preferred_account(&b, restored.generation),
        Err(AuthError::SessionUnavailable)
    );
    let remaining = auth.snapshot().pop().unwrap();
    assert_eq!(remaining.context, a);
    assert_eq!(auth.preferred_account().unwrap(), None);
    assert_eq!(
        auth.save_fallback_account(&remaining.context, remaining.generation),
        Ok(a.account_id.clone())
    );
    drop(auth);
    assert_eq!(
        fixture
            .open_json_auth(directory.path())
            .preferred_account()
            .unwrap(),
        Some(a.account_id)
    );
}

/// После выхода из последнего аккаунта выбор удаляется без участия оболочки.
#[test]
fn preferred_account_clears_on_logout_without_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(|_, _| unreachable!());
    let auth = fixture.open_json_auth(directory.path());
    let a = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (a, generation) = auth
        .complete_login_with_generation(a.id, "project")
        .unwrap();
    auth.save_preferred_account(&a, generation).unwrap();
    auth.logout_generation(&a, generation).unwrap();
    drop(auth);

    assert!(!directory.path().join("preferred-account.json").exists());
    let auth = fixture.open_json_auth(directory.path());
    assert_eq!(auth.preferred_account().unwrap(), None);
    block_on(auth.restore()).unwrap();
    assert!(auth.snapshot().is_empty());
}

/// После прерывания между выходом и переключением сохраняет пустой выбор, пока запасной вход офлайн.
#[test]
fn preferred_account_reopens_with_offline_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(|user, _| {
        if user == "b" {
            Err(IamError::Temporary)
        } else {
            Ok(project_token(user, "restored", None))
        }
    });
    let auth = fixture.open_json_auth(directory.path());
    let a = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (a, generation_a) = auth
        .complete_login_with_generation(a.id, "project")
        .unwrap();
    let b = auth.begin_login(SERVER, "b", "password", None).unwrap();
    let (b, _) = auth
        .complete_login_with_generation(b.id, "project")
        .unwrap();
    auth.save_preferred_account(&a, generation_a).unwrap();
    auth.logout_generation(&a, generation_a).unwrap();
    drop(auth); // Приложение завершилось до сохранения запасного входа.

    let auth = fixture.open_json_auth(directory.path());
    assert_eq!(auth.preferred_account().unwrap(), None);
    block_on(auth.restore()).unwrap();
    let offline = auth.snapshot().pop().unwrap();
    assert_eq!(offline.context, b);
    assert_eq!(offline.status, SessionStatus::TemporarilyUnavailable);
    assert_eq!(
        auth.save_fallback_account(&b, offline.generation),
        Err(AuthError::SessionUnavailable)
    );
    assert_eq!(auth.preferred_account().unwrap(), None);
    let b = auth.begin_login(SERVER, "b", "password", None).unwrap();
    let (b, generation_b) = auth
        .complete_login_with_generation(b.id, "project")
        .unwrap();
    auth.save_preferred_account(&b, generation_b).unwrap();
    drop(auth);

    let auth = fixture.open_json_auth(directory.path());
    block_on(auth.restore()).unwrap();
    assert_eq!(
        auth.snapshot()[0].status,
        SessionStatus::TemporarilyUnavailable
    );
    let c = auth.begin_login(SERVER, "c", "password", None).unwrap();
    let (c, generation_c) = auth
        .complete_login_with_generation(c.id, "project")
        .unwrap();
    assert_eq!(
        auth.save_fallback_account(&c, generation_c),
        Ok(b.account_id.clone())
    );
    assert_eq!(auth.preferred_account().unwrap(), Some(b.account_id));
}

/// При восстановлении чистит сохранённую отметку о выходе и устаревший выбор.
#[test]
fn preferred_account_clears_when_restore_finishes_tombstone() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(|_, _| unreachable!());
    let auth = fixture.open_json_auth(directory.path());
    let a = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (a, generation) = auth
        .complete_login_with_generation(a.id, "project")
        .unwrap();
    auth.save_preferred_account(&a, generation).unwrap();
    fixture
        .stores
        .fail_secret_remove
        .store(true, Ordering::SeqCst);
    assert_eq!(
        auth.logout_generation(&a, generation),
        Err(AuthError::LogoutPending)
    );
    drop(auth); // Приложение завершилось после записи отметки, до удаления секрета.

    let preference = directory.path().join("preferred-account.json");
    assert!(preference.exists());
    let auth = fixture.open_json_auth(directory.path());
    assert_eq!(auth.preferred_account().unwrap(), None);
    assert!(!preference.exists());
    block_on(auth.restore()).unwrap();
    assert!(auth.snapshot().is_empty());
    assert_eq!(auth.preferred_account().unwrap(), None);
}

/// Проверяет, что повторный вход после незавершённого выхода не возвращает старый выбор.
#[test]
fn preferred_account_stays_cleared_on_login_over_tombstone() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(|_, _| unreachable!());
    let auth = fixture.open_json_auth(directory.path());
    let attempt = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (a, generation) = auth
        .complete_login_with_generation(attempt.id, "project")
        .unwrap();
    auth.save_preferred_account(&a, generation).unwrap();
    fixture
        .stores
        .fail_secret_remove
        .store(true, Ordering::SeqCst);
    assert_eq!(
        auth.logout_generation(&a, generation),
        Err(AuthError::LogoutPending)
    );

    let attempt = auth.begin_login(SERVER, "a", "password", None).unwrap();
    let (signed_in, new_generation) = auth
        .complete_login_with_generation(attempt.id, "project")
        .unwrap();
    assert_eq!(signed_in.account_id, a.account_id);
    assert_ne!(new_generation, generation);
    assert_eq!(auth.preferred_account().unwrap(), None);

    auth.save_preferred_account(&signed_in, new_generation)
        .unwrap();
    assert_eq!(
        auth.preferred_account().unwrap(),
        Some(signed_in.account_id)
    );
}

/// Проверяет отказ при неизвестном проекте, отмене и истечении попытки.
#[test]
fn project_selection_rejects_unknown_cancelled_and_expired_attempts() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let first = fixture
        .auth
        .begin_login(SERVER, "a", "password", None)
        .unwrap();
    assert_eq!(
        fixture.auth.complete_login(first.id, "another project"),
        Err(AuthError::UnknownProject)
    );
    fixture.auth.cancel_login(first.id);
    assert_eq!(
        fixture.auth.complete_login(first.id, "project"),
        Err(AuthError::AttemptUnavailable)
    );
    let second = fixture
        .auth
        .begin_login(SERVER, "a", "password", None)
        .unwrap();
    fixture.clock.advance(301);
    assert_eq!(
        fixture.auth.complete_login(second.id, "project"),
        Err(AuthError::AttemptUnavailable)
    );
    assert!(fixture.auth.snapshot().is_empty());
    assert!(fixture.stores.secrets.lock().unwrap().is_empty());
}

/// Проверяет, что сбой восстановления одного аккаунта не мешает другому и что отозванный токен требует входа.
#[test]
fn restore_is_independent_and_detects_rejected_credentials() {
    let fixture = Fixture::new(|user, _| {
        if user == "b" {
            Err(IamError::ReauthenticationRequired)
        } else {
            Ok(project_token(user, "restored", None))
        }
    });
    let a = fixture.login("a");
    let b = fixture.login("b");

    let restarted = fixture.restart();
    block_on(restarted.restore()).unwrap();
    assert_eq!(
        block_on(restarted.access_token(&a, Service::Messenger)).unwrap(),
        "restored"
    );
    assert_eq!(
        block_on(restarted.access_token(&b, Service::Messenger)),
        Err(AuthError::ReauthenticationRequired)
    );
    let restored = restarted.snapshot();
    assert!(restored.iter().any(|session| {
        session.context == b
            && session.status == SessionStatus::ReauthenticationRequired
            && session.login.as_deref() == Some("b")
    }));
    assert!(
        restored
            .iter()
            .any(|session| { session.context == a && session.login.as_deref() == Some("a") })
    );
    let mut wrong_context = a;
    wrong_context.project_id = "tampered".into();
    assert_eq!(
        block_on(restarted.access_token(&wrong_context, Service::Messenger)),
        Err(AuthError::SessionUnavailable)
    );
}

/// Проверяет, что повтор обновляет только выбранное поколение без фоновой очистки других аккаунтов.
#[test]
fn retry_session_only_refreshes_the_requested_generation() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let fixture = Fixture::new(move |user, attempt| {
        recorded.lock().unwrap().push(user.to_owned());
        if attempt <= 2 {
            Err(IamError::Temporary)
        } else {
            Ok(project_token(user, "restored", None))
        }
    });
    let a = fixture.login("a");
    let b = fixture.login("b");
    let restarted = fixture.restart();
    block_on(restarted.restore()).unwrap();

    let leaving = restarted
        .begin_login(SERVER, "leaving", "password", None)
        .unwrap();
    let leaving = restarted.complete_login(leaving.id, "project").unwrap();
    fixture
        .stores
        .fail_secret_remove
        .store(true, Ordering::SeqCst);
    assert_eq!(
        restarted.logout(&leaving.account_id),
        Err(AuthError::LogoutPending)
    );
    let snapshot = || restarted.snapshot();
    let before = snapshot();
    let session_for = |owner: &OwnerContext| {
        before
            .iter()
            .find(|session| &session.context == owner)
            .unwrap()
    };
    let a_before = session_for(&a);
    let b_before = session_for(&b);
    let leaving_before = session_for(&leaving);
    assert_eq!(a_before.status, SessionStatus::TemporarilyUnavailable);
    assert_eq!(b_before.status, SessionStatus::TemporarilyUnavailable);
    assert_eq!(leaving_before.status, SessionStatus::SigningOut);

    let mut wrong_owner = b.clone();
    wrong_owner.project_id = "other-project".into();
    for (owner, generation) in [
        (&b, SessionGeneration(b_before.generation.0 + 1)),
        (&wrong_owner, b_before.generation),
        (&leaving, leaving_before.generation),
    ] {
        assert_eq!(
            block_on(restarted.retry_session(owner, generation)),
            Err(AuthError::SessionUnavailable)
        );
    }
    assert_eq!(snapshot(), before);
    assert_eq!(requests.lock().unwrap().len(), 2);

    fixture.clock.advance(2);
    block_on(restarted.retry_session(&b, b_before.generation)).unwrap();
    let after = snapshot();
    assert!(after.contains(a_before));
    assert!(after.contains(leaving_before));
    assert!(after.iter().any(|session| {
        session.context == b
            && session.generation == b_before.generation
            && session.status == SessionStatus::Active
    }));
    assert_eq!(requests.lock().unwrap()[2..], ["b"]);
    assert_eq!(
        block_on(restarted.retry_session(&b, b_before.generation)),
        Err(AuthError::SessionUnavailable)
    );
    assert_eq!(requests.lock().unwrap().len(), 3);
}

/// Проверяет, что параллельные запросы делят обновление и сохраняют замену токена один раз даже при отмене ожидания.
#[test]
fn concurrent_refresh_survives_cancellation_and_persists_rotation_once() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let fixture = Fixture::new(move |user, _| {
        started_tx.send(()).unwrap();
        release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        Ok(project_token(user, "new-access", Some("new-refresh")))
    });
    let owner = fixture.login("a");
    fixture.clock.advance(110);

    let mut task_cx = Context::from_waker(noop_waker_ref());
    {
        let mut cancelled = pin!(fixture.auth.access_token(&owner, Service::Messenger));
        assert!(cancelled.as_mut().poll(&mut task_cx).is_pending());
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    let mut retained = pin!(fixture.auth.access_token(&owner, Service::Messenger));
    assert!(retained.as_mut().poll(&mut task_cx).is_pending());
    release_tx.send(()).unwrap();
    assert_eq!(block_on(retained).unwrap(), "new-access");
    assert_eq!(fixture.iam.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture
            .stores
            .secrets
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap(),
        "new-refresh"
    );
    assert_eq!(fixture.auth.snapshot()[0].token_version, 2);
}

/// Проверяет повтор записи нового секрета без второго запроса к IAM.
#[test]
fn failed_rotation_save_retries_storage_without_replaying_network() {
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "next", Some("rotated"))));
    let owner = fixture.login("a");
    fixture.clock.advance(110);
    fixture
        .stores
        .fail_secret_save
        .store(true, Ordering::SeqCst);

    assert_eq!(
        block_on(fixture.auth.access_token(&owner, Service::Messenger)).unwrap(),
        "sign-in"
    );
    assert_eq!(fixture.auth.snapshot()[0].token_version, 1);
    fixture.clock.advance(3);
    assert_eq!(
        block_on(fixture.auth.access_token(&owner, Service::Messenger)).unwrap(),
        "next"
    );
    assert_eq!(fixture.iam.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.auth.snapshot()[0].token_version, 2);
}

/// Проверяет, что сбой записи аккаунта сохраняет прежнюю сессию и секрет.
#[test]
fn failed_account_save_preserves_previous_session_and_secret() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let account = fixture.login("a");
    let prior_sessions = fixture.auth.snapshot();
    let prior_secrets = fixture.stores.secrets.lock().unwrap().clone();
    let attempt = fixture
        .auth
        .begin_login(SERVER, "a", "password", None)
        .unwrap();
    fixture
        .stores
        .fail_account_save
        .store(true, Ordering::SeqCst);
    assert_eq!(
        fixture.auth.complete_login(attempt.id, "project"),
        Err(AuthError::Storage(StoreError))
    );
    assert_eq!(fixture.auth.snapshot(), prior_sessions);
    assert_eq!(*fixture.stores.secrets.lock().unwrap(), prior_secrets);
    assert!(block_on(fixture.auth.access_token(&account, Service::Messenger)).is_ok());
}

/// Восстанавливает прежний контекст B, отклоняет чужой вход и оставляет сессию A действующей.
#[test]
fn session_recovery_keeps_owner_and_rejects_cancelled_or_replaced_attempts() {
    let fixture = Fixture::new(|user, _| {
        if user == "b" {
            Err(IamError::ReauthenticationRequired)
        } else {
            Ok(project_token(user, "renewed-a", None))
        }
    });
    let a = fixture.login("a");
    let b = fixture.login("b");
    fixture.clock.advance(110);
    let auth = &fixture.auth;
    assert_eq!(
        block_on(auth.access_token(&b, Service::Messenger)),
        Err(AuthError::ReauthenticationRequired)
    );
    let original = auth.snapshot();
    let locked_b = original.iter().find(|saved| saved.context == b).unwrap();
    let generation = locked_b.generation;
    assert_eq!(locked_b.status, SessionStatus::ReauthenticationRequired);
    assert_eq!(
        auth.begin_session_recovery(
            &b,
            generation,
            "a",
            "password",
            None,
            SessionRecoveryControl::default()
        )
        .err(),
        Some(AuthError::RecoveryOwnerMismatch)
    );

    let begin = || {
        auth.begin_session_recovery(
            &b,
            generation,
            "b",
            "password",
            None,
            SessionRecoveryControl::default(),
        )
        .unwrap()
    };
    let cancelled = begin();
    auth.cancel_login(cancelled.id);
    assert_eq!(
        auth.complete_login(cancelled.id, "project"),
        Err(AuthError::AttemptUnavailable)
    );
    assert_eq!(auth.snapshot(), original);

    let old = begin();
    let recovery = begin();
    assert_eq!(
        auth.complete_login(recovery.id, "other-project"),
        Err(AuthError::UnknownProject)
    );
    let (owner, recovered_generation) = auth
        .complete_login_with_generation(recovery.id, "project")
        .unwrap();
    assert_eq!(owner, b);
    assert_ne!(generation, recovered_generation);
    assert_eq!(
        auth.complete_login(old.id, "project"),
        Err(AuthError::AttemptUnavailable)
    );

    let snapshot = auth.snapshot();
    let recovered = snapshot.iter().find(|saved| saved.context == b).unwrap();
    assert_eq!(recovered.status, SessionStatus::Active);
    assert_eq!(recovered.generation, recovered_generation);
    assert_eq!(
        snapshot.iter().find(|saved| saved.context == a),
        original.iter().find(|saved| saved.context == a)
    );
    assert_eq!(
        block_on(auth.access_token(&a, Service::Messenger)).as_deref(),
        Ok("renewed-a")
    );
    assert_eq!(
        block_on(auth.access_token(&b, Service::Messenger)).as_deref(),
        Ok("sign-in")
    );
}

/// Проверяет UUID push входа при чтении старых и повреждённых записей.
#[test]
fn loading_accounts_rejects_nil_push_login() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("a");
    let set_push_login = |login| {
        fixture
            .stores
            .accounts
            .lock()
            .unwrap()
            .get_mut(&owner.account_id)
            .unwrap()
            .push_login = login;
    };
    set_push_login(None);
    assert_eq!(fixture.restart().load_accounts(), Ok(()));
    set_push_login(Some(uuid::Uuid::nil()));
    assert_eq!(
        fixture.restart().load_accounts(),
        Err(AuthError::Storage(StoreError))
    );
    set_push_login(Some(uuid::Uuid::new_v4()));
    assert_eq!(fixture.restart().load_accounts(), Ok(()));
}

/// Восстанавливает сохранённую область при изменении полноты метаданных организации.
#[test]
fn session_recovery_keeps_saved_organization_when_iam_metadata_changes() {
    for (saved, listed, selected, expected) in [
        (None, Some("org"), Some("org"), Ok(())),
        (None, Some("org"), None, Ok(())),
        (None, None, Some("org"), Ok(())),
        (Some("org"), None, None, Ok(())),
        (
            Some("org"),
            Some("another-org"),
            None,
            Err(AuthError::UnknownProject),
        ),
        (
            Some("org"),
            None,
            Some("another-org"),
            Err(AuthError::UnknownProject),
        ),
        (
            None,
            Some("org"),
            Some("another-org"),
            Err(AuthError::Iam(IamError::InvalidResponse)),
        ),
    ] {
        let fixture = Fixture::new(|_, _| Err(IamError::ReauthenticationRequired));
        *fixture.iam.organizations.lock().unwrap() = OrganizationClaims {
            listed: saved,
            selected: saved,
        };
        let owner = fixture.login("b");
        assert_eq!(owner.organization_id, saved.unwrap_or(SERVER));
        fixture.clock.advance(110);
        let auth = &fixture.auth;
        assert_eq!(
            block_on(auth.access_token(&owner, Service::Messenger)),
            Err(AuthError::ReauthenticationRequired),
        );
        let locked = auth.snapshot().pop().unwrap();
        let original_secret_key = fixture.stores.accounts.lock().unwrap()[&owner.account_id]
            .secret_key
            .clone();
        *fixture.iam.organizations.lock().unwrap() = OrganizationClaims { listed, selected };
        let attempt = auth
            .begin_session_recovery(
                &owner,
                locked.generation,
                "b",
                "password",
                None,
                SessionRecoveryControl::default(),
            )
            .unwrap();
        let result = auth.complete_login_with_generation(attempt.id, &owner.project_id);
        let snapshot = auth.snapshot().pop().unwrap();
        let stored = fixture.stores.accounts.lock().unwrap()[&owner.account_id].clone();
        assert_eq!(stored.context, owner);
        match expected {
            Ok(()) => {
                let (restored, generation) = result.unwrap();
                assert_eq!(restored, owner);
                assert_eq!(snapshot.context, owner);
                assert_eq!(snapshot.status, SessionStatus::Active);
                assert_eq!(snapshot.generation, generation);
                assert_ne!(generation, locked.generation);
                assert_ne!(stored.secret_key, original_secret_key);
                assert_eq!(
                    block_on(auth.access_token(&owner, Service::Messenger)).as_deref(),
                    Ok("sign-in")
                );
            }
            Err(error) => {
                assert_eq!(result, Err(error));
                assert_eq!(snapshot, locked);
                assert_eq!(stored.secret_key, original_secret_key);
            }
        }
    }
}

/// Даёт проверить состояние операции, пока рабочий поток ждёт разрешения теста.
struct RecoveryGate {
    reached: mpsc::Sender<()>,   // Сообщает тесту, что дошли до нужного этапа.
    release: mpsc::Receiver<()>, // Разрешает фоновой операции продолжиться.
}

impl RecoveryGate {
    /// Готовит барьер, уведомление о входе и разрешение для тестового потока.
    fn new() -> (Self, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (reached, entered) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        (Self { reached, release }, entered, resume)
    }

    /// Ждёт решения теста в фоне с ограничением времени на случай его сбоя.
    fn hold(self) {
        self.reached.send(()).unwrap();
        self.release.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

/// Останавливает первую проверку времени после ответа IAM на выбор проекта.
struct RecoveryClock {
    now: Instant,                                 // Фиксированное монотонное время теста.
    iam: Arc<TestIam>, // Тестовый IAM отмечает ответ перед возвращением токена.
    previous_selections: usize, // Сколько ответов было до начала восстановления.
    after_selection: Mutex<Option<RecoveryGate>>, // Однократный барьер до фиксации сессии.
}

impl Clock for RecoveryClock {
    /// Приостанавливает проверку после ответа IAM, пока тест не отменит восстановление.
    fn now(&self) -> Instant {
        if self.iam.selections.load(Ordering::SeqCst) > self.previous_selections
            && let Some(gate) = self.after_selection.lock().unwrap().take()
        {
            gate.hold();
        }
        self.now
    }
}

/// Отмена после IAM сохраняет исходную запись, а после начала записи возвращает отказ.
#[test]
fn session_recovery_cancellation_stops_at_commit_boundary() {
    let fixture = Fixture::new(|user, _| {
        if user == "b" {
            Err(IamError::ReauthenticationRequired)
        } else {
            Ok(project_token(user, "renewed-a", None))
        }
    });
    let a = fixture.login("a");
    let b = fixture.login("b");
    let (after_iam, iam_returned, resume) = RecoveryGate::new();
    let auth = Auth::with_clock(
        fixture.iam.clone(),
        fixture.stores.clone(),
        fixture.stores.clone(),
        Arc::new(RecoveryClock {
            now: fixture.clock.now(),
            iam: fixture.iam.clone(),
            previous_selections: fixture.iam.selections.load(Ordering::SeqCst),
            after_selection: Mutex::new(Some(after_iam)),
        }),
    );
    block_on(auth.restore()).unwrap();
    let before = auth.snapshot();
    let account = before.iter().find(|saved| saved.context == b).unwrap();
    assert_eq!(account.status, SessionStatus::ReauthenticationRequired);
    let generation = account.generation;
    let prior_secrets = fixture.stores.secrets.lock().unwrap().clone();
    let start = || {
        let control = SessionRecoveryControl::default();
        let attempt = auth
            .begin_session_recovery(&b, generation, "b", "password", None, control.clone())
            .unwrap();
        let auth = auth.clone();
        let result = thread::spawn(move || auth.complete_login(attempt.id, "project"));
        (control, result)
    };

    let (control, cancelled) = start();
    iam_returned.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(control.try_cancel());
    resume.send(()).unwrap();
    assert_eq!(
        cancelled.join().unwrap(),
        Err(AuthError::AttemptUnavailable)
    );
    assert_eq!(auth.snapshot(), before);
    assert_eq!(*fixture.stores.secrets.lock().unwrap(), prior_secrets);

    let (before_save, saving, resume) = RecoveryGate::new();
    *fixture.stores.before_secret_save.lock().unwrap() = Some(before_save);
    let (control, completing) = start();
    saving.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(control.is_committing());
    assert!(!control.try_cancel());
    resume.send(()).unwrap();
    assert_eq!(completing.join().unwrap(), Ok(b.clone()));
    let after = auth.snapshot();
    assert_eq!(
        after.iter().find(|saved| saved.context == a),
        before.iter().find(|saved| saved.context == a)
    );
    let restored = after.iter().find(|saved| saved.context == b).unwrap();
    assert_eq!(restored.status, SessionStatus::Active);
    assert_ne!(restored.generation, generation);
}

/// Проверяет продолжение очистки после перезапуска без восстановления сессии.
#[test]
fn failed_logout_cleanup_survives_restart_without_reauthenticating() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let b = fixture.login("b");
    let new_process = fixture.restart();
    fixture
        .stores
        .fail_secret_remove
        .store(true, Ordering::SeqCst);
    assert_eq!(
        new_process.logout(&b.account_id),
        Err(AuthError::LogoutPending)
    );
    assert!(AccountStore::load(&*fixture.stores).unwrap()[0].signed_out);

    let restarted = fixture.restart();
    block_on(restarted.restore()).unwrap();
    assert!(restarted.snapshot().is_empty());
    assert!(fixture.stores.secrets.lock().unwrap().is_empty());
    assert!(fixture.stores.accounts.lock().unwrap().is_empty());
}

/// Проверяет, что запоздавший ответ не перезаписывает новый вход и не затрагивает другой аккаунт.
#[test]
fn a_late_refresh_cannot_replace_relogin_or_affect_another_account() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let fixture = Fixture::new(move |user, _| {
        if user == "b" {
            started_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
        Ok(project_token(user, "new-access", Some("new-refresh")))
    });
    let a = fixture.login("a");
    let b = fixture.login("b");
    fixture.clock.advance(110);

    let auth = fixture.auth.clone();
    let old_owner = b.clone();
    let request =
        thread::spawn(move || block_on(auth.access_token(&old_owner, Service::Messenger)));
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    fixture.auth.logout(&b.account_id).unwrap();
    assert_eq!(fixture.login("b"), b);
    let new_generation = fixture
        .auth
        .snapshot()
        .into_iter()
        .find(|session| session.context == b)
        .unwrap()
        .generation;
    release_tx.send(()).unwrap();

    assert_eq!(request.join().unwrap(), Err(AuthError::SessionUnavailable));
    assert_eq!(
        block_on(fixture.auth.access_token(&a, Service::Messenger)).unwrap(),
        "new-access"
    );
    assert_eq!(
        block_on(fixture.auth.access_token(&b, Service::Messenger)).unwrap(),
        "sign-in"
    );
    let b_session = fixture
        .auth
        .snapshot()
        .into_iter()
        .find(|session| session.context == b)
        .unwrap();
    assert_eq!(b_session.generation, new_generation);
    assert_eq!(b_session.token_version, 1);
}

/// Проверяет использование ещё действующего токена при сбое и завершение сессии при смене владельца.
#[test]
fn temporary_failure_keeps_valid_token_but_owner_mismatch_ends_session() {
    let fixture = Fixture::new(|_, attempt| {
        if attempt == 1 {
            Err(IamError::Temporary)
        } else {
            Ok(project_token("wrong-user", "bad-access", None))
        }
    });
    let owner = fixture.login("a");
    fixture.clock.advance(110);
    assert_eq!(
        block_on(fixture.auth.access_token(&owner, Service::Messenger)).unwrap(),
        "sign-in"
    );
    fixture.clock.advance(3);
    assert_eq!(
        block_on(fixture.auth.access_token(&owner, Service::Messenger)),
        Err(AuthError::ReauthenticationRequired)
    );
    assert_eq!(
        fixture.auth.snapshot()[0].status,
        SessionStatus::ReauthenticationRequired
    );
}

/// Читает подтверждённый счётчик при временном сбое входа и закрывает кэш после выхода.
#[tokio::test]
async fn folders_keep_confirmed_cache_readable_during_temporary_auth_failure() {
    let fixture = Fixture::new(|_, _| Err(IamError::Temporary));
    let owner = fixture.login("a");
    let generation = fixture.auth.snapshot()[0].generation;
    let storage = Arc::new(Storage::in_memory().unwrap());
    let sync = EventSync::new(fixture.auth.clone(), storage.clone());
    let folders = workspace_core::messenger::MessengerSource::new()
        .unwrap()
        .folders(storage);
    sync.apply(
        &owner,
        generation,
        "messenger",
        Event::UnreadChanged {
            cursor: Cursor {
                epoch_generation: "test".into(),
                epoch_version: 2,
            },
            count: 9,
        },
    )
    .unwrap();
    let mut sessions = fixture.auth.subscribe();
    fixture.clock.advance(121);
    let current_auth = fixture.auth.clone();
    let current_owner = owner.clone();
    let token = tokio::spawn(async move {
        current_auth
            .access_token(&current_owner, Service::Messenger)
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(snapshot) = sessions.next().await {
            if snapshot[0].status == SessionStatus::TemporarilyUnavailable {
                return;
            }
        }
        panic!("подписка закрылась до временного сбоя");
    })
    .await
    .expect("авторизация не сообщила о временном сбое");
    let snapshot = folders.snapshot(&fixture.auth, &owner, generation).unwrap();
    assert_eq!(snapshot.unread_count(uuid::Uuid::nil()), Some(9));
    assert!(folders.retry(&fixture.auth, &owner, generation).is_err());

    fixture.auth.logout(&owner.account_id).unwrap();
    assert!(folders.snapshot(&fixture.auth, &owner, generation).is_err());
    token.abort();
}

/// Подписчик узнаёт только об изменениях, зафиксированных вместе с курсором его владельца.
#[test]
fn avatar_updates_follow_the_committed_messenger_cursor() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("a");
    let generation = fixture.auth.snapshot()[0].generation;
    let sync = EventSync::new(
        fixture.auth.clone(),
        Arc::new(Storage::in_memory().unwrap()),
    );
    let mut changes = sync.subscribe();
    let user_id = uuid::Uuid::from_u128(2);
    let file = format!("urn:image:{}", uuid::Uuid::from_u128(3));
    let cursor = |epoch_version| Cursor {
        epoch_generation: "test".into(),
        epoch_version,
    };
    let apply = |version, avatar| {
        sync.apply(
            &owner,
            generation,
            "messenger",
            Event::UserUpdated {
                cursor: cursor(version),
                user_id,
                avatar,
                sidebar: None,
            },
        )
        .unwrap()
    };
    let expected = SyncUpdate {
        context: owner.clone(),
        generation,
        change: SyncChange::AvatarChanged { user_id },
    };

    assert_eq!(
        apply(1, AvatarUpdate::Reference(Some(file.clone()))),
        ApplyOutcome::Applied
    );
    assert_eq!(changes.try_recv().unwrap(), expected);
    assert_eq!(sync.cursor(&owner, "messenger").unwrap(), Some(cursor(1)));

    assert_eq!(
        apply(1, AvatarUpdate::Reference(None)),
        ApplyOutcome::Duplicate
    );
    assert_eq!(
        apply(2, AvatarUpdate::Reference(Some(file))),
        ApplyOutcome::Applied
    );
    assert!(matches!(
        changes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    assert_eq!(apply(3, AvatarUpdate::Reconcile), ApplyOutcome::Applied);
    assert_eq!(changes.try_recv().unwrap(), expected);
    assert_eq!(
        apply(4, AvatarUpdate::Reference(None)),
        ApplyOutcome::Applied
    );
    assert_eq!(changes.try_recv().unwrap(), expected);
    assert_eq!(sync.cursor(&owner, "messenger").unwrap(), Some(cursor(4)));
}

/// Проверяет, что медленный подписчик получает последнее состояние без секретов.
#[test]
fn slow_subscriber_receives_latest_snapshot_without_secrets() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let mut changes = fixture.auth.subscribe();
    assert!(block_on(changes.next()).unwrap().is_empty());
    let a = fixture.login("a");
    let b = fixture.login("b");
    fixture.auth.logout(&a.account_id).unwrap();
    let latest = block_on(changes.next()).unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].context, b);
}

/// Подключение для теста. Первый элемент — параметры сессии, второй — канал подачи событий.
type TestConnection = (
    SourceSession, // Параметры, с которыми источник открыли.
    async_mpsc::Sender<Result<Event, SourceError>>, // Канал для передачи событий или ошибок.
);

/// Подмена источника событий, сообщающая тесту о каждом подключении.
struct TestSource(async_mpsc::UnboundedSender<TestConnection>); // Канал уведомлений о новых подключениях.

impl EventSource for TestSource {
    /// Возвращает имя тестового источника мессенджера.
    fn id(&self) -> &str {
        "messenger"
    }

    /// Передаёт тесту параметры подключения и возвращает поток событий из канала.
    fn connect(&self, session: SourceSession) -> BoxFuture<'_, Result<EventStream, SourceError>> {
        Box::pin(async move {
            let (send, receive) = async_mpsc::channel(4);
            self.0
                .send((session, send))
                .map_err(|_| SourceError::Temporary)?;
            let stream = futures::stream::unfold(receive, |mut receive| async move {
                receive.recv().await.map(|event| (event, receive))
            });
            Ok(Box::pin(stream) as EventStream)
        })
    }
}

/// Создаёт тестовое событие с общим идентификатором сообщения.
fn incoming(version: u64, text: &str) -> Event {
    incoming_with_id(version, "shared-message-id", text)
}

/// Создаёт событие с заданной позицией, идентификатором и текстом сообщения.
fn incoming_with_id(version: u64, id: &str, text: &str) -> Event {
    Event::MessageCreated {
        read: None,
        cursor: Cursor {
            epoch_generation: "test-epoch".into(),
            epoch_version: version,
        },
        message: Message {
            id: id.into(),
            body: MessageBody::Markdown(text.into()),
        },
        placement: None,
        metadata: None,
    }
}

/// Проверяет запись снимков отправки, отказ базы и запрет записи после выхода.
#[test]
fn prepared_send_is_persisted_only_for_active_session() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("sender");
    let generation = fixture.auth.snapshot()[0].generation;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("outbox.sqlite3");
    let storage = Arc::new(Storage::open(&path).unwrap());
    let sync = EventSync::new(fixture.auth.clone(), storage.clone());
    let stream = uuid::Uuid::from_u128(1);
    let topic = uuid::Uuid::from_u128(2);
    let first = sync
        .prepare_send(&owner, generation, stream, topic, "**Текст**\n".into())
        .unwrap();
    let second = sync
        .prepare_send(&owner, generation, stream, topic, "**Текст**\n".into())
        .unwrap();
    assert_ne!(first.canonical_id, second.canonical_id);
    assert_ne!(first.public_id, second.public_id);
    assert_eq!(
        (first.stream_id, first.topic_id, first.body.markdown()),
        (stream, topic, Some("**Текст**\n"))
    );

    // Триггер имитирует отказ SQLite именно во время сохранения новой записи.
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TRIGGER reject_outbox BEFORE INSERT ON messenger_outbox BEGIN SELECT RAISE(FAIL, 'test write failure'); END;").unwrap();
    assert!(
        sync.prepare_send(&owner, generation, stream, topic, "error".into())
            .is_err()
    );
    connection
        .execute_batch("DROP TRIGGER reject_outbox;")
        .unwrap();
    fixture.auth.logout(&owner.account_id).unwrap();
    assert!(
        sync.prepare_send(&owner, generation, stream, topic, "stale".into())
            .is_err()
    );
    drop(sync);
    drop(storage);
    drop(connection);
    let reopened = Storage::open(&path).unwrap();
    assert_eq!(reopened.pending_sends(&owner).unwrap(), vec![first, second]);
}

/// Проверяет восстановление счётчика, порядок снимков, повторы сообщений и выход из сессии.
#[test]
fn messenger_updates_are_committed_deduplicated_and_scoped_to_the_session() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let first = fixture.login("first");
    let second = fixture.login("second");
    let generation = |owner: &OwnerContext| {
        fixture
            .auth
            .snapshot()
            .into_iter()
            .find(|s| s.context == *owner)
            .unwrap()
            .generation
    };
    let first_generation = generation(&first);
    let second_generation = generation(&second);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sync.sqlite3");
    let storage = Arc::new(Storage::open(&path).unwrap());
    let sync = EventSync::new(fixture.auth.clone(), storage.clone());
    let mut updates = sync.subscribe();
    let cursor = |version| Cursor {
        epoch_generation: "test-epoch".into(),
        epoch_version: version,
    };

    // Существующая база уже содержит курсор, но ещё не содержит счётчики.
    sync.apply(
        &first,
        first_generation,
        "messenger",
        Event::Checkpoint(cursor(10)),
    )
    .unwrap();
    sync.apply(
        &first,
        first_generation,
        "messenger",
        Event::UnreadBaseline {
            cursor: cursor(10),
            count: 4,
        },
    )
    .unwrap();
    sync.apply(
        &second,
        second_generation,
        "messenger",
        Event::UnreadBaseline {
            cursor: cursor(5),
            count: 29,
        },
    )
    .unwrap();
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: first.clone(),
            generation: first_generation,
            change: SyncChange::Unread(4)
        }
    );
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: first.clone(),
            generation: first_generation,
            change: SyncChange::MessengerSourceReady,
        }
    );
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: second.clone(),
            generation: second_generation,
            change: SyncChange::Unread(29)
        }
    );
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: second.clone(),
            generation: second_generation,
            change: SyncChange::MessengerSourceReady,
        }
    );
    assert_eq!(sync.cursor(&first, "messenger").unwrap(), Some(cursor(10)));
    assert_eq!(sync.cursor(&second, "messenger").unwrap(), None);

    sync.apply(
        &second,
        second_generation,
        "messenger",
        Event::UnreadChanged {
            cursor: cursor(5),
            count: 28,
        },
    )
    .unwrap();
    assert_eq!(sync.cursor(&second, "messenger").unwrap(), Some(cursor(5)));
    assert_eq!(sync.unread(&second).unwrap(), Some(29));
    assert!(updates.try_recv().is_err());

    let live = |version| Event::IncomingMessage {
        read: None,
        cursor: cursor(version),
        message: Message {
            id: "direct-message".into(),
            body: MessageBody::Markdown("hello".into()),
        },
        scope: workspace_core::storage::HistoryScope {
            stream_id: uuid::Uuid::from_u128(100),
            topic_id: None,
        },
        placement: None,
        metadata: None,
    };
    sync.apply(&second, second_generation, "messenger", live(6))
        .unwrap();
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: second.clone(),
            generation: second_generation,
            change: SyncChange::IncomingMessage {
                scope: workspace_core::storage::HistoryScope {
                    stream_id: uuid::Uuid::from_u128(100),
                    topic_id: None
                },
                message_id: "direct-message".into(),
                created_at: None,
            },
        }
    );
    assert!(
        storage
            .message(&second, "direct-message")
            .unwrap()
            .is_some()
    );
    sync.apply(&second, second_generation, "messenger", live(6))
        .unwrap();
    sync.apply(&second, second_generation, "messenger", live(7))
        .unwrap();
    assert!(updates.try_recv().is_err());

    sync.apply(
        &second,
        second_generation,
        "messenger",
        Event::UnreadChanged {
            cursor: cursor(8),
            count: 30,
        },
    )
    .unwrap();
    assert_eq!(
        updates.try_recv().unwrap(),
        SyncUpdate {
            context: second.clone(),
            generation: second_generation,
            change: SyncChange::Unread(30)
        }
    );
    assert_eq!(sync.cursor(&second, "messenger").unwrap(), Some(cursor(8)));
    let reopened = Storage::open(&path).unwrap();
    assert_eq!(reopened.unread(&first).unwrap(), Some(4));
    assert_eq!(reopened.unread(&second).unwrap(), Some(30));

    fixture.auth.logout(&second.account_id).unwrap();
    assert!(
        sync.apply(
            &second,
            second_generation,
            "messenger",
            Event::UnreadChanged {
                cursor: cursor(9),
                count: 31
            }
        )
        .is_err()
    );
    assert!(updates.try_recv().is_err());
    assert_eq!(reopened.unread(&second).unwrap(), Some(30));
}

/// Проверяет, что клик открывает только сохранённую цель в исходной действующей сессии.
#[test]
fn notification_target_requires_matching_session_conversation_and_message() {
    let fixture = Fixture::new(|_, _| unreachable!());
    let first = fixture.login("first");
    let second = fixture.login("second");
    let generation = |owner: &OwnerContext| {
        fixture
            .auth
            .snapshot()
            .into_iter()
            .find(|session| session.context == *owner)
            .unwrap()
            .generation
    };
    let second_generation = generation(&second);
    let sync = EventSync::new(
        fixture.auth.clone(),
        Arc::new(Storage::in_memory().unwrap()),
    );
    let cursor = Cursor {
        epoch_generation: "test-epoch".into(),
        epoch_version: 1,
    };
    let message = Message {
        id: "direct-message".into(),
        body: MessageBody::Markdown("hello".into()),
    };
    // То же сообщение видно обоим участникам, но уведомление получил только второй.
    sync.apply(
        &first,
        generation(&first),
        "messenger",
        Event::MessageCreated {
            read: None,
            cursor: cursor.clone(),
            message: message.clone(),
            placement: None,
            metadata: None,
        },
    )
    .unwrap();
    sync.apply(
        &second,
        second_generation,
        "messenger",
        Event::IncomingMessage {
            read: None,
            cursor,
            message,
            scope: workspace_core::storage::HistoryScope {
                stream_id: uuid::Uuid::from_u128(101),
                topic_id: None,
            },
            placement: None,
            metadata: None,
        },
    )
    .unwrap();

    let target = NotificationTarget {
        context: second.clone(),
        scope: workspace_core::storage::HistoryScope {
            stream_id: uuid::Uuid::from_u128(101),
            topic_id: None,
        },
        message_id: "direct-message".into(),
    };
    assert_eq!(
        sync.resolve_notification_target(target.clone(), second_generation)
            .unwrap(),
        target
    );
    let wrong_account = NotificationTarget {
        context: first.clone(),
        ..target.clone()
    };
    assert!(matches!(
        sync.resolve_notification_target(wrong_account, generation(&first)),
        Err(NotificationTargetError::UnknownTarget)
    ));
    let wrong_project = NotificationTarget {
        context: OwnerContext {
            project_id: "other-project".into(),
            ..second.clone()
        },
        ..target.clone()
    };
    assert!(matches!(
        sync.resolve_notification_target(wrong_project, second_generation),
        Err(NotificationTargetError::Auth(AuthError::SessionUnavailable))
    ));
    for wrong_target in [
        NotificationTarget {
            scope: workspace_core::storage::HistoryScope {
                stream_id: uuid::Uuid::from_u128(102),
                topic_id: None,
            },
            ..target.clone()
        },
        NotificationTarget {
            message_id: "other-message".into(),
            ..target.clone()
        },
    ] {
        assert!(matches!(
            sync.resolve_notification_target(wrong_target, second_generation),
            Err(NotificationTargetError::UnknownTarget)
        ));
    }

    fixture.auth.logout(&second.account_id).unwrap();
    assert_eq!(fixture.login("second"), second);
    assert_ne!(generation(&second), second_generation);
    assert!(matches!(
        sync.resolve_notification_target(target, second_generation),
        Err(NotificationTargetError::Auth(AuthError::SessionUnavailable))
    ));
}

/// Подтверждённое сетевое чтение закрывает только группу с точно прочитанными UUID.
#[test]
fn notification_flags_require_every_delivery_in_the_exact_topic_and_owner() {
    use uuid::Uuid;

    let fixture = Fixture::new(|_, _| unreachable!());
    let owner = fixture.login("a");
    let other = fixture.login("b");
    let generation = |owner: &OwnerContext| {
        fixture
            .auth
            .snapshot()
            .iter()
            .find(|session| session.context == *owner)
            .unwrap()
            .generation
    };
    let active = generation(&owner);
    let sync = EventSync::new(
        fixture.auth.clone(),
        Arc::new(Storage::in_memory().unwrap()),
    );
    let stream = Uuid::from_u128(10);
    let topic = Uuid::from_u128(11);
    let first = Uuid::from_u128(12);
    let second = Uuid::from_u128(13);
    let scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(topic),
    };
    let other_scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(Uuid::from_u128(14)),
    };
    let cursor = |epoch_version| Cursor {
        epoch_generation: "epoch".into(),
        epoch_version,
    };
    for (number, id) in [(1, first), (2, second)] {
        sync.apply(
            &owner,
            active,
            "messenger",
            Event::IncomingMessage {
                cursor: cursor(number),
                message: Message {
                    id: id.to_string(),
                    body: MessageBody::Markdown("text".into()),
                },
                scope,
                placement: Some(MessagePlacement {
                    stream_id: stream.to_string(),
                    topic_id: topic.to_string(),
                }),
                metadata: (id == second).then(|| HistoryMetadata {
                    author_id: Some(Uuid::from_u128(21)),
                    created_at: HistoryTime::parse("2026-01-01T10:00:00Z").unwrap(),
                    updated_at: None,
                    native_source: Some(true),
                }),
                read: Some(false),
            },
        )
        .unwrap();
    }
    let ids = [first, second];
    assert!(
        !sync
            .notification_messages_read(&owner, active, scope, &ids)
            .unwrap()
    );
    let mut updates = sync.subscribe();
    for (version, id) in [(3, first), (4, second)] {
        sync.apply(
            &owner,
            active,
            "messenger",
            Event::HistoryRead {
                cursor: cursor(version),
                flags: vec![(id, true)],
                scope: (id == second).then_some(scope),
                revalidate: false,
            },
        )
        .unwrap();
        assert_eq!(
            updates.try_recv().unwrap().change,
            SyncChange::ActivityChanged
        );
        assert_eq!(
            updates.try_recv().unwrap(),
            SyncUpdate {
                context: owner.clone(),
                generation: active,
                change: SyncChange::HistoryReadChanged { scope },
            },
        );
        assert!(updates.try_recv().is_err());
        assert_eq!(
            sync.notification_messages_read(&owner, active, scope, &ids)
                .unwrap(),
            id == second
        );
    }
    sync.apply(
        &owner,
        active,
        "messenger",
        Event::HistoryRead {
            cursor: cursor(5),
            flags: vec![(first, false)],
            scope: Some(other_scope),
            revalidate: false,
        },
    )
    .unwrap();
    assert_eq!(
        updates.try_recv().unwrap().change,
        SyncChange::ActivityChanged
    );
    assert!(updates.try_recv().is_err());
    assert!(
        sync.notification_messages_read(&owner, active, scope, &[first])
            .unwrap()
    );

    assert!(
        !sync
            .notification_messages_read(&owner, active, other_scope, &ids)
            .unwrap()
    );
    assert!(
        !sync
            .notification_messages_read(&other, generation(&other), scope, &ids)
            .unwrap()
    );
    let target = NotificationTarget {
        context: owner,
        scope,
        message_id: first.to_string(),
    };
    assert_eq!(
        sync.resolve_notification_target(target.clone(), active)
            .unwrap(),
        target
    );
    let forged = NotificationTarget {
        scope: other_scope,
        ..target
    };
    assert!(matches!(
        sync.resolve_notification_target(forged, active),
        Err(NotificationTargetError::UnknownTarget)
    ));
}

/// Ждёт, пока условие выполнится, и ограничивает время ожидания.
async fn wait_for(test: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !test() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition did not become true");
}

/// Проверяет повтор события после сбоя записи без остановки второго аккаунта.
#[tokio::test]
async fn runtime_replays_event_after_cursor_write_failure() {
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "refreshed", None)));
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("replay.sqlite3");
    let storage = Arc::new(Storage::open(&path).unwrap());
    let sync = Arc::new(EventSync::new(fixture.auth.clone(), storage.clone()));
    let a = fixture.login("a");
    let b = fixture.login("b");
    let generations: HashMap<_, _> = fixture
        .auth
        .snapshot()
        .into_iter()
        .map(|session| (session.context.account_id, session.generation))
        .collect();
    let cursor = |version| Cursor {
        epoch_generation: "test-epoch".into(),
        epoch_version: version,
    };
    for owner in [&a, &b] {
        sync.apply(
            owner,
            generations[&owner.account_id],
            "messenger",
            Event::Checkpoint(cursor(4)),
        )
        .unwrap();
    }
    let mut updates = sync.subscribe();
    let (connections, mut receive) = async_mpsc::unbounded_channel();
    let runtime = Runtime::new(sync.clone(), vec![Arc::new(TestSource(connections))]).unwrap();
    let (shutdown, stopped) = oneshot::channel();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));
    let mut connected = HashMap::new();
    for _ in 0..2 {
        let (session, send) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
            .await
            .expect("initial connection timed out")
            .unwrap();
        assert_eq!(session.cursor, Some(cursor(4)));
        connected.insert(session.context.account_id, send);
    }
    let send_a = connected.remove(&a.account_id).unwrap();
    let send_b = connected.remove(&b.account_id).unwrap();
    let fault = rusqlite::Connection::open(&path).unwrap();
    fault.execute_batch("CREATE TRIGGER fail_cursor_replay BEFORE UPDATE ON sync_cursors WHEN NEW.epoch_version = 8 BEGIN SELECT RAISE(ABORT, 'test cursor write failure'); END;").unwrap();
    let event = Event::IncomingMessage {
        read: None,
        cursor: cursor(8),
        message: Message {
            id: "replayed".into(),
            body: MessageBody::Markdown("for B".into()),
        },
        scope: workspace_core::storage::HistoryScope {
            stream_id: uuid::Uuid::from_u128(100),
            topic_id: None,
        },
        placement: None,
        metadata: None,
    };
    send_b.send(Ok(event.clone())).await.unwrap();
    let (reconnected, send_b_new) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .expect("B did not reconnect after write failure")
        .unwrap();
    assert_eq!(reconnected.context, b);
    assert_eq!(reconnected.generation, generations[&b.account_id]);
    assert_eq!(reconnected.cursor, Some(cursor(4)));
    assert!(send_b.is_closed());
    assert_eq!(storage.message(&b, "replayed").unwrap(), None);
    assert_eq!(sync.cursor(&b, "messenger").unwrap(), Some(cursor(4)));
    assert!(updates.try_recv().is_err());

    // A продолжает обработку, пока ошибка записи B ещё включена.
    send_a
        .send(Ok(incoming_with_id(5, "message-a", "for A")))
        .await
        .unwrap();
    wait_for(|| sync.cursor(&a, "messenger").unwrap() == Some(cursor(5))).await;
    assert!(storage.message(&a, "message-a").unwrap().is_some());
    assert!(!send_a.is_closed());
    assert!(updates.try_recv().is_err());
    fault
        .execute_batch("DROP TRIGGER fail_cursor_replay")
        .unwrap();
    send_b_new.send(Ok(event.clone())).await.unwrap();
    let update = tokio::time::timeout(Duration::from_secs(5), updates.recv())
        .await
        .expect("B update timed out")
        .unwrap();
    assert_eq!(
        update,
        SyncUpdate {
            context: b.clone(),
            generation: generations[&b.account_id],
            change: SyncChange::IncomingMessage {
                scope: workspace_core::storage::HistoryScope {
                    stream_id: uuid::Uuid::from_u128(100),
                    topic_id: None
                },
                message_id: "replayed".into(),
                created_at: None,
            }
        }
    );
    assert_eq!(
        storage.message(&b, "replayed").unwrap(),
        event.message().cloned()
    );
    assert_eq!(sync.cursor(&b, "messenger").unwrap(), Some(cursor(8)));
    send_b_new.send(Ok(event)).await.unwrap();
    send_b_new
        .send(Ok(Event::Checkpoint(cursor(9))))
        .await
        .unwrap();
    wait_for(|| sync.cursor(&b, "messenger").unwrap() == Some(cursor(9))).await;
    assert!(updates.try_recv().is_err());
    assert!(receive.try_recv().is_err());
    assert!(!send_a.is_closed());
    shutdown.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .expect("runtime shutdown timed out")
        .unwrap()
        .unwrap();
}

/// Проверяет отдельные потоки двух аккаунтов и возобновление с последней записанной позиции.
#[tokio::test]
async fn runtime_tracks_two_accounts_and_resumes_from_the_committed_cursor() {
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "refreshed", None)));
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("sync.sqlite3");
    let storage = Arc::new(Storage::open(&db_path).unwrap());
    let sync = Arc::new(EventSync::new(fixture.auth.clone(), storage.clone()));
    let (connections, mut receive) = async_mpsc::unbounded_channel();
    let runtime = Runtime::new(sync.clone(), vec![Arc::new(TestSource(connections))]).unwrap();
    let (shutdown, stopped) = oneshot::channel();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));

    let a = fixture.login("a");
    let b = fixture.login("b");
    let mut connected = HashMap::new();
    for _ in 0..2 {
        let (session, send) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.access_token, "sign-in");
        assert!(session.cursor.is_none());
        assert!(
            connected
                .insert(session.context.account_id, (session.generation, send))
                .is_none()
        );
    }
    let (generation_a, send_a) = connected.remove(&a.account_id).unwrap();
    let (generation_b, send_b) = connected.remove(&b.account_id).unwrap();
    let event_a = incoming(4, "for A");
    let event_b = incoming(7, "for B");
    send_a.send(Ok(event_a.clone())).await.unwrap();
    send_b.send(Ok(event_b.clone())).await.unwrap();
    wait_for(|| {
        sync.cursor(&a, "messenger").unwrap().as_ref() == Some(event_a.cursor())
            && sync.cursor(&b, "messenger").unwrap().as_ref() == Some(event_b.cursor())
    })
    .await;
    assert_eq!(
        storage.message(&a, &event_a.message().unwrap().id).unwrap(),
        Some(event_a.message().unwrap().clone())
    );
    assert_eq!(
        storage.message(&b, &event_b.message().unwrap().id).unwrap(),
        Some(event_b.message().unwrap().clone())
    );

    let next_a = incoming_with_id(5, "next-message-id", "next A");
    let fault = rusqlite::Connection::open(&db_path).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER fail_cursor BEFORE UPDATE ON sync_cursors
         WHEN NEW.epoch_version = 5
         BEGIN SELECT RAISE(ABORT, 'test cursor write failure'); END;",
        )
        .unwrap();
    assert!(matches!(
        sync.apply(&a, generation_a, "messenger", next_a.clone()),
        Err(workspace_core::sync::SyncError::Storage(_)),
    ));
    assert_eq!(
        storage.message(&a, &next_a.message().unwrap().id).unwrap(),
        None
    );
    assert_eq!(
        sync.cursor(&a, "messenger").unwrap().as_ref(),
        Some(event_a.cursor())
    );
    assert_eq!(
        sync.cursor(&b, "messenger").unwrap().as_ref(),
        Some(event_b.cursor())
    );
    fault.execute_batch("DROP TRIGGER fail_cursor").unwrap();

    fixture.clock.advance(110);
    assert_eq!(
        fixture
            .auth
            .access_token(&a, Service::Messenger)
            .await
            .unwrap(),
        "refreshed"
    );
    let (reconnected, send_a_new) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reconnected.context, a);
    assert_eq!(reconnected.generation, generation_a);
    assert_eq!(reconnected.cursor.as_ref(), Some(event_a.cursor()));
    assert_eq!(reconnected.access_token, "refreshed");
    assert!(send_a.is_closed());
    assert!(!send_b.is_closed());

    fixture.auth.logout(&b.account_id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), send_b.closed())
        .await
        .unwrap();
    assert!(!send_a_new.is_closed());

    assert_eq!(fixture.login("b"), b);
    let (restored_b, send_b_new) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored_b.context, b);
    assert_ne!(restored_b.generation, generation_b);
    assert_eq!(restored_b.cursor.as_ref(), Some(event_b.cursor()));

    let stale_b = incoming_with_id(8, "stale-message-id", "stale B");
    assert!(matches!(
        sync.apply(&b, generation_b, "messenger", stale_b.clone()),
        Err(workspace_core::sync::SyncError::Auth(
            AuthError::SessionUnavailable
        )),
    ));
    send_a_new.send(Ok(next_a.clone())).await.unwrap();
    wait_for(|| sync.cursor(&a, "messenger").unwrap().as_ref() == Some(next_a.cursor())).await;

    shutdown.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(send_a_new.is_closed());
    assert!(send_b_new.is_closed());
    let reopened = Storage::open(&db_path).unwrap();
    assert_eq!(
        reopened.message(&a, &next_a.message().unwrap().id).unwrap(),
        Some(next_a.message().unwrap().clone())
    );
    assert_eq!(
        reopened
            .message(&b, &event_b.message().unwrap().id)
            .unwrap(),
        Some(event_b.message().unwrap().clone())
    );
    assert_eq!(
        reopened.cursor(&a, "messenger").unwrap(),
        Some(next_a.cursor().clone())
    );
    assert_eq!(
        reopened.cursor(&b, "messenger").unwrap(),
        Some(event_b.cursor().clone())
    );
    assert_eq!(
        reopened
            .message(&b, &stale_b.message().unwrap().id)
            .unwrap(),
        None
    );
}

/// Проверяет, что чтение возобновляется после временного сбоя IAM при переподключении.
#[tokio::test]
async fn runtime_recovers_after_temporary_iam_failure_on_reconnect() {
    let fixture = Fixture::new(|user, attempt| {
        if attempt == 1 {
            Err(IamError::Temporary)
        } else {
            Ok(project_token(user, "recovered", None))
        }
    });
    let owner = fixture.login("a");
    let storage = Arc::new(Storage::in_memory().unwrap());
    let sync = Arc::new(EventSync::new(fixture.auth.clone(), storage));
    let (connections, mut receive) = async_mpsc::unbounded_channel();
    let runtime = Runtime::new(sync, vec![Arc::new(TestSource(connections))]).unwrap();
    let (shutdown, stopped) = oneshot::channel();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));

    let (initial, stream) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    fixture.clock.advance(121);
    drop(stream);
    wait_for(|| fixture.auth.snapshot()[0].status == SessionStatus::TemporarilyUnavailable).await;
    fixture.clock.advance(3);

    let (reconnected, _stream) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reconnected.context, owner);
    assert_eq!(reconnected.generation, initial.generation);
    assert!(reconnected.token_version > initial.token_version);
    assert_eq!(reconnected.access_token, "recovered");
    shutdown.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// Проверяет, что после отказа сервера токен обновляется с задержкой даже до истечения срока.
#[tokio::test]
async fn runtime_refreshes_a_token_rejected_before_expiry() {
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "replacement", None)));
    let owner = fixture.login("a");
    let storage = Arc::new(Storage::in_memory().unwrap());
    let sync = Arc::new(EventSync::new(fixture.auth.clone(), storage));
    let (connections, mut receive) = async_mpsc::unbounded_channel();
    let runtime = Runtime::new(sync, vec![Arc::new(TestSource(connections))]).unwrap();
    let (shutdown, stopped) = oneshot::channel();
    let worker = tokio::spawn(runtime.run(async {
        let _ = stopped.await;
    }));

    let (initial, stream) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    stream.send(Err(SourceError::Unauthorized)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stream.closed())
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), receive.recv())
            .await
            .is_err()
    );
    assert_eq!(fixture.iam.refreshes.load(Ordering::SeqCst), 0);

    let (replacement, _stream) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replacement.context, owner);
    assert_eq!(replacement.generation, initial.generation);
    assert_eq!(replacement.token_version, initial.token_version + 1);
    assert_eq!(replacement.access_token, "replacement");
    assert_eq!(fixture.iam.refreshes.load(Ordering::SeqCst), 1);
    shutdown.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// Проверяет замену живых потоков, повтор сигнала и выход аккаунта перед восстановлением.
#[tokio::test]
async fn bootstrap_recovers_live_streams_on_wake() {
    let fixture = Fixture::new(|user, _| Ok(project_token(user, "refreshed", None)));
    let directory = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::open(directory.path().join("wake.sqlite3")).unwrap());
    let sync = Arc::new(EventSync::new(fixture.auth.clone(), storage));
    let (connections, mut receive) = async_mpsc::unbounded_channel();
    let runtime = Runtime::new(sync.clone(), vec![Arc::new(TestSource(connections))]).unwrap();
    let (wake, signals) = async_mpsc::channel(2);
    let (shutdown, stopped) = oneshot::channel();
    let worker = tokio::spawn(workspace_core::bootstrap::run_with_wake(
        runtime,
        None,
        Some(signals),
        async {
            let _ = stopped.await;
        },
        |restored| {
            restored.expect("restore accounts");
            Ok::<(), workspace_core::runtime::RuntimeError>(())
        },
    ));
    let a = fixture.login("a");
    let b = fixture.login("b");
    let mut streams = HashMap::new();
    for _ in 0..2 {
        let (session, send) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
            .await
            .expect("initial connection")
            .unwrap();
        streams.insert(session.context, send);
    }
    let event_a = incoming(4, "for A");
    let event_b = incoming(7, "for B");
    streams[&a].send(Ok(event_a.clone())).await.unwrap();
    streams[&b].send(Ok(event_b.clone())).await.unwrap();
    wait_for(|| {
        sync.cursor(&a, "messenger").unwrap().as_ref() == Some(event_a.cursor())
            && sync.cursor(&b, "messenger").unwrap().as_ref() == Some(event_b.cursor())
    })
    .await;

    // Оба потока ещё живы; два сигнала должны заменить каждый только один раз.
    wake.try_send(()).unwrap();
    wake.try_send(()).unwrap();
    let mut restored = HashMap::new();
    for _ in 0..2 {
        let (session, send) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
            .await
            .expect("connection after wake")
            .unwrap();
        let old = streams
            .remove(&session.context)
            .expect("one replacement per stream");
        assert!(old.is_closed());
        let expected = if session.context == a {
            event_a.cursor()
        } else {
            event_b.cursor()
        };
        assert_eq!(session.cursor.as_ref(), Some(expected));
        restored.insert(session.context, send);
    }
    assert!(restored.values().all(|send| !send.is_closed()));
    assert!(receive.try_recv().is_err());

    // Выход до запуска замены исключает B из свежего снимка, нужного для подключения.
    wake.try_send(()).unwrap();
    fixture.auth.logout(&b.account_id).unwrap();
    let (session, send) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .expect("second connection for A")
        .unwrap();
    assert_eq!(session.context, a);
    assert_eq!(session.cursor.as_ref(), Some(event_a.cursor()));
    assert!(restored[&a].is_closed());
    tokio::time::timeout(Duration::from_secs(5), restored[&b].closed())
        .await
        .expect("B disconnected after logout");
    assert!(!send.is_closed());
    assert!(receive.try_recv().is_err());
    shutdown.send(()).unwrap();
    worker.await.unwrap().unwrap();
}
