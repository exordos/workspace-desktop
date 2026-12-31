//! Проверяет регистрацию и выход через экспортируемый MobileAuth и локальный HTTPS.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use workspace_core::auth::{
    AccountStore, Auth, Clock, IamClient, IamError, IamProject, IamToken, SecretStore,
    SessionRecoveryControl, SessionStatus, StoreError,
};

use super::MobileAuth;
use crate::{
    MobileApnsEnvironment, MobilePushDelivery, MobilePushRegistrationError,
    MobilePushRegistrationStatus,
    login::OwnerContext,
    login_storage::LoginStorage,
    session::tests::{
        TestIam, auth_for_project, auth_for_project_replacement,
        auth_for_project_replacement_with_storage, auth_for_project_with_storage,
    },
};

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ALICE: &str = "22222222-2222-4222-8222-222222222222";
const BOB: &str = "33333333-3333-4333-8333-333333333333";
const APP: &str = "com.exordos.workspace.desktop";
const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");

/// Возвращает отказ при восстановлении сессии, сохраняя обычный вход через IAM.
struct RecoveryIam {
    server: String, // Адрес локального сервера.
    inner: TestIam, // Ответы входа и выбора проекта.
}

impl IamClient for RecoveryIam {
    /// Использует адрес тестового сервера.
    fn normalize_server(&self, _: &str) -> Result<String, IamError> {
        Ok(self.server.clone())
    }

    /// Возвращает токен пользователя.
    fn login(
        &self,
        server: &str,
        user: &str,
        password: &str,
        otp: Option<&str>,
    ) -> Result<IamToken, IamError> {
        self.inner.login(server, user, password, otp)
    }

    /// Подставляет UUID проекта для запросов push.
    fn projects(&self, server: &str, token: &str) -> Result<Vec<IamProject>, IamError> {
        let mut projects = self.inner.projects(server, token)?;
        projects[0].id = PROJECT.into();
        Ok(projects)
    }

    /// Подтверждает проект при новом входе.
    fn select_project(
        &self,
        server: &str,
        token: &str,
        project: &str,
    ) -> Result<IamToken, IamError> {
        self.inner.select_project(server, token, project)
    }

    /// Имитирует окончательный отказ для сохранённого входа.
    fn refresh(&self, _: &str, _: &str) -> Result<IamToken, IamError> {
        Err(IamError::ReauthenticationRequired)
    }
}

/// Имитирует Keychain, включая недоступность записей пушей при выходе.
#[derive(Default)]
struct PushStore {
    entries: Mutex<HashMap<String, String>>, // Секреты тестового профиля.
    unavailable: AtomicBool,                 // Имитирует отказ хранилища пушей.
}

impl PushStore {
    /// Возвращает число ключей превью без чтения их содержимого.
    fn private_keys(&self) -> usize {
        self.entries
            .lock()
            .unwrap()
            .keys()
            .filter(|key| key.contains(":preview:"))
            .count()
    }
}

impl SecretStore for PushStore {
    /// Читает запись, пока хранилище доступно.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(StoreError);
        }
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }

    /// Сохраняет запись тестового Keychain.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.entries
            .lock()
            .unwrap()
            .insert(key.into(), value.into());
        Ok(())
    }

    /// Удаляет запись из тестового Keychain.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Принимает HTTPS-запросы и позволяет тесту задерживать ответ сервера.
struct Server {
    listener: TcpListener, // Тест слушает случайный порт.
    tls: TlsAcceptor,      // Использует сертификат из фикстуры Workspace.
}

impl Server {
    /// Запускает локальный сервер, чьи запросы тест проверяет по очереди.
    async fn start() -> Self {
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            tls: TlsAcceptor::from(Arc::new(config)),
        }
    }

    /// Возвращает origin, который выдаёт фиктивный IAM.
    fn url(&self) -> String {
        format!("https://{}", self.listener.local_addr().unwrap())
    }

    /// Принимает метод, путь, bearer и JSON. У запроса есть фиксированный срок ожидания.
    async fn next(&self) -> Request {
        timeout(Duration::from_secs(8), async {
            let (socket, _) = self.listener.accept().await.unwrap();
            let socket = self.tls.accept(socket).await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap().to_owned();
            let path = parts.next().unwrap().to_owned();
            let mut auth = None;
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("authorization") {
                    auth = Some(value.trim().to_owned());
                }
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            let body = if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            };
            Request {
                socket,
                method,
                path,
                auth,
                body,
            }
        })
        .await
        .expect("ожидался HTTPS-запрос регистрации")
    }

    /// Отвечает на публичную проверку поддержки, проверяя отсутствие токена доступа.
    async fn discovery(&self, enabled: bool) {
        let request = self.next().await;
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/api/workspace/v1/messenger/server_settings");
        assert!(request.auth.is_none());
        request
            .respond(
                "200 OK",
                Some(json!({"apns_push_notifications_enabled": enabled, "apns_app_ids": [APP]})),
            )
            .await;
    }
}

/// HTTP-запрос Workspace, который ещё ждёт ответа.
struct Request {
    socket: BufReader<TlsStream<TcpStream>>, // Сокет ответа.
    method: String,                          // Метод из HTTP.
    path: String,                            // Путь запроса.
    auth: Option<String>,                    // Фиктивный токен авторизации.
    body: Value,                             // Тело регистрации или Null.
}

impl Request {
    /// Проверяет метод, владельца bearer и путь, возвращает UUID регистрации.
    fn registration_id(&self, method: &str, user: &str) -> uuid::Uuid {
        assert_eq!(self.method, method);
        assert!(
            self.auth
                .as_deref()
                .is_some_and(|auth| auth == format!("Bearer access-{user}"))
        );
        let id = self
            .path
            .strip_prefix("/api/workspace/v1/push_devices/")
            .unwrap();
        uuid::Uuid::parse_str(id).unwrap()
    }

    /// Возвращает ответ сервера и закрывает соединение фикстуры.
    async fn respond(mut self, status: &str, body: Option<Value>) {
        let body = body.map_or_else(String::new, |body| body.to_string());
        let reply = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        );
        self.socket
            .get_mut()
            .write_all(reply.as_bytes())
            .await
            .unwrap();
    }

    /// Подтверждает точный UUID, проект и пользователя, как сервер Workspace.
    async fn confirm(self, status: &str, id: uuid::Uuid, user: &str) {
        self.respond(
            status,
            Some(json!({"uuid": id, "project_id": PROJECT, "user_uuid": user, "app_id": APP})),
        )
        .await;
    }
}

/// Создаёт мост с настоящим клиентом PushRegistration и доверием к локальной фикстуре.
fn mobile(server: &Server, store: Arc<PushStore>) -> Arc<MobileAuth> {
    mobile_with_auth(store, auth_for_project(Some(server.url()), Some(PROJECT)))
}

/// Подключает пуши к заданному Auth, чтобы повторно открыть тот же профиль.
fn mobile_with_auth(store: Arc<PushStore>, auth: workspace_core::auth::Auth) -> Arc<MobileAuth> {
    let mut mobile = MobileAuth::with_auth(auth);
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    mobile.push = Some(Arc::new(
        workspace_core::push_registration::PushRegistration::with_private_ca(store, ca.as_ref())
            .unwrap(),
    ));
    Arc::new(mobile)
}

/// Входит через тот же мост, который вызывает Swift.
async fn login(mobile: &MobileAuth, user: &str) -> (OwnerContext, u64) {
    let attempt = mobile
        .begin_login("fixture".into(), user.into(), "fixture".into(), None)
        .await
        .unwrap();
    let session = mobile
        .complete_login_with_generation(attempt.attempt_id, PROJECT.into())
        .await
        .unwrap();
    (session.owner, session.generation)
}

/// Отправляет фиктивный APNs Data через экспортированную UniFFI-операцию.
fn register(
    mobile: &Arc<MobileAuth>,
    owner: &OwnerContext,
    generation: u64,
    environment: MobileApnsEnvironment,
) -> JoinHandle<Result<MobilePushRegistrationStatus, MobilePushRegistrationError>> {
    let mobile = mobile.clone();
    let owner = owner.clone();
    tokio::spawn(async move {
        mobile
            .reconcile_push_registration(
                owner,
                generation,
                APP.into(),
                MobilePushDelivery::Apns {
                    environment,
                    token: vec![0x0a, 0x10, 0xff],
                },
            )
            .await
    })
}

/// Старый сервер или другой Bundle ID не должен получить токен нового приложения.
#[tokio::test]
async fn requires_advertised_application_and_matching_confirmation() {
    let server = Server::start().await;
    let mobile = mobile(&server, Arc::new(PushStore::default()));
    let (owner, generation) = login(&mobile, ALICE).await;
    for settings in [
        json!({"apns_push_notifications_enabled": true}),
        json!({"apns_push_notifications_enabled": true, "apns_app_ids": ["com.exordos.workspace"]}),
    ] {
        let task = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
        server.next().await.respond("200 OK", Some(settings)).await;
        assert_eq!(
            task.await.unwrap(),
            Ok(MobilePushRegistrationStatus::ServerDisabled)
        );
    }
    let task = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let id = request.registration_id("PUT", ALICE);
    request.respond("201 Created", Some(json!({
        "uuid": id, "project_id": PROJECT, "user_uuid": ALICE, "app_id": "com.exordos.workspace"
    }))).await;
    assert_eq!(
        task.await.unwrap(),
        Err(MobilePushRegistrationError::Rejected)
    );
}

/// Проверяет форму PUT, повтор, отклонение чужого ответа и отзыв с недоступной сетью.
#[tokio::test]
async fn reconciles_apns_and_retries_removal_only_for_original_owner() {
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let mobile = mobile(&server, store.clone());
    let (alice, generation) = login(&mobile, ALICE).await;
    let (bob, bob_generation) = login(&mobile, BOB).await;
    assert_eq!(
        mobile
            .reconcile_push_registration(
                alice.clone(),
                generation,
                APP.into(),
                MobilePushDelivery::Apns {
                    environment: MobileApnsEnvironment::Sandbox,
                    token: Vec::new(),
                }
            )
            .await,
        Err(MobilePushRegistrationError::InvalidInput),
    );
    let first = register(&mobile, &alice, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", ALICE);
    let encryption = request.body["encryption"].clone();
    assert_eq!(request.body["transport"], "apns_sandbox");
    assert_eq!(request.body["platform"], "ios");
    assert_eq!(request.body["app_id"], APP);
    assert_eq!(request.body["registration_token"], "0a10ff");
    assert_eq!(encryption["kind"], "HPKE");
    assert_eq!(
        encryption["algorithm"],
        "HPKE-v1-BASE-X25519-HKDF-SHA256-AES-256-GCM"
    );
    assert_eq!(encryption["public_key"].as_str().unwrap().len(), 43);
    assert_eq!(encryption.as_object().unwrap().len(), 4);
    request.respond("503 Service Unavailable", None).await;
    assert_eq!(
        first.await.unwrap(),
        Err(MobilePushRegistrationError::Retryable)
    );

    let repeat = register(
        &mobile,
        &alice,
        generation,
        MobileApnsEnvironment::Production,
    );
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("PUT", ALICE), original);
    assert_eq!(request.body["transport"], "apns");
    assert_eq!(request.body["encryption"], encryption);
    request.confirm("200 OK", original, BOB).await;
    assert_eq!(
        repeat.await.unwrap(),
        Err(MobilePushRegistrationError::Rejected)
    );

    let repeat = register(
        &mobile,
        &alice,
        generation,
        MobileApnsEnvironment::Production,
    );
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("PUT", ALICE), original);
    assert_eq!(request.body["encryption"], encryption);
    request.confirm("200 OK", original, ALICE).await;
    assert_eq!(
        repeat.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered {
            registration_id: original.to_string()
        })
    );

    let exiting = mobile.clone();
    let leaving = alice.clone();
    let logout = tokio::spawn(async move { exiting.logout(leaving, generation).await });
    let removal = server.next().await;
    assert_eq!(removal.registration_id("DELETE", ALICE), original);
    assert_eq!(store.private_keys(), 0);
    removal.respond("503 Service Unavailable", None).await;
    logout.await.unwrap().unwrap();
    assert_eq!(
        register(&mobile, &alice, generation, MobileApnsEnvironment::Sandbox)
            .await
            .unwrap(),
        Err(MobilePushRegistrationError::StaleSession)
    );

    let registering_bob = register(
        &mobile,
        &bob,
        bob_generation,
        MobileApnsEnvironment::Sandbox,
    );
    server.discovery(false).await;
    assert_eq!(
        registering_bob.await.unwrap(),
        Ok(MobilePushRegistrationStatus::ServerDisabled)
    );

    let (alice, generation) = login(&mobile, ALICE).await;
    let entering = register(&mobile, &alice, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let pending = server.next().await;
    assert_eq!(pending.registration_id("DELETE", ALICE), original);
    pending.respond("503 Service Unavailable", None).await;
    let request = server.next().await;
    let current = request.registration_id("PUT", ALICE);
    assert_ne!(current, original);
    assert_ne!(request.body["encryption"], encryption);
    request.confirm("201 Created", current, ALICE).await;
    assert_eq!(
        entering.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered {
            registration_id: current.to_string()
        })
    );

    let deny = tokio::spawn(async move {
        mobile
            .reconcile_push_registration(alice, generation, APP.into(), MobilePushDelivery::Denied)
            .await
    });
    let mut deleted = Vec::new();
    for _ in 0..2 {
        let request = server.next().await;
        deleted.push(request.registration_id("DELETE", ALICE));
        request.respond("503 Service Unavailable", None).await;
    }
    assert!(deleted.contains(&original) && deleted.contains(&current));
    assert_eq!(
        deny.await.unwrap(),
        Ok(MobilePushRegistrationStatus::PermissionDenied)
    );
    assert_eq!(store.private_keys(), 0);
}

/// Поздний PUT не подтверждает регистрацию после выхода и очищается при повторном входе.
#[tokio::test]
async fn logout_is_bounded_during_an_unfinished_put() {
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let mobile = mobile(&server, store.clone());
    let (owner, generation) = login(&mobile, ALICE).await;
    let delayed = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", ALICE);

    timeout(Duration::from_secs(7), mobile.logout(owner, generation))
        .await
        .unwrap()
        .unwrap();
    assert!(mobile.session_snapshot().unwrap().is_empty());
    assert_eq!(store.private_keys(), 0);
    request.confirm("201 Created", original, ALICE).await;
    assert_eq!(
        delayed.await.unwrap(),
        Err(MobilePushRegistrationError::StaleSession)
    );

    let (owner, generation) = login(&mobile, ALICE).await;
    let anew = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", ALICE), original);
    request.respond("204 No Content", None).await;
    let request = server.next().await;
    let current = request.registration_id("PUT", ALICE);
    assert_ne!(current, original);
    request.confirm("201 Created", current, ALICE).await;
    assert_eq!(
        anew.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered {
            registration_id: current.to_string()
        })
    );
}

/// Обычный выход сохраняет отзыв при недоступном Keychain и не оставляет токен авторизации.
#[tokio::test]
async fn push_storage_failure_does_not_block_normal_logout() {
    assert_logout_recovers_push_store(false).await;
}

/// Повторный вход того же владельца сохраняет отзыв прежней регистрации даже без повторного PUT.
#[tokio::test]
async fn same_owner_relogin_retires_previous_login_without_reconcile() {
    assert_logout_recovers_push_store(true).await;
}

/// Восстановление сохраняет UUID регистрации, а явный вход отзывает его.
#[tokio::test]
async fn recovery_keeps_push_until_explicit_same_owner_login() {
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let accounts = Arc::new(LoginStorage::default());
    let open_auth = || {
        Auth::new(
            Arc::new(RecoveryIam {
                server: server.url(),
                inner: TestIam::default(),
            }),
            accounts.clone(),
            accounts.clone(),
        )
    };
    let first = mobile_with_auth(store.clone(), open_auth());
    let (owner, _) = login(&first, ALICE).await;
    let generation = first.session_snapshot().unwrap()[0].generation;
    let registration = register(&first, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", ALICE);
    request.confirm("201 Created", original, ALICE).await;
    assert!(registration.await.unwrap().is_ok());
    first.close();

    let auth = open_auth();
    auth.restore().await.unwrap();
    let expired = auth.snapshot().remove(0);
    assert_eq!(expired.status, SessionStatus::ReauthenticationRequired);
    let attempt = auth
        .begin_session_recovery(
            &expired.context,
            expired.generation,
            ALICE,
            "fixture",
            None,
            SessionRecoveryControl::default(),
        )
        .unwrap();
    let mobile = mobile_with_auth(store.clone(), auth);
    let recovered = mobile
        .complete_login_with_generation(attempt.id.0, PROJECT.into())
        .await
        .unwrap();
    assert_eq!(recovered.owner, owner);
    assert!(
        AccountStore::load(accounts.as_ref()).unwrap()[0]
            .displaced_push_logins
            .is_empty()
    );
    let registration = register(
        &mobile,
        &owner,
        recovered.generation,
        MobileApnsEnvironment::Sandbox,
    );
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("PUT", ALICE), original);
    request.confirm("201 Created", original, ALICE).await;
    assert!(registration.await.unwrap().is_ok());

    let (owner, generation) = login(&mobile, ALICE).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", ALICE), original);
    request.respond("204 No Content", None).await;
    let registration = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let replacement = request.registration_id("PUT", ALICE);
    assert_ne!(replacement, original);
    request.confirm("201 Created", replacement, ALICE).await;
    assert!(registration.await.unwrap().is_ok());
}

/// Проверяет, что после выхода старый UUID будет снят даже при сбое Keychain.
async fn assert_logout_recovers_push_store(relogin: bool) {
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let accounts = Arc::new(LoginStorage::default());
    let open = || {
        mobile_with_auth(
            store.clone(),
            auth_for_project_with_storage(Some(server.url()), Some(PROJECT), accounts.clone()),
        )
    };
    let mobile = open();
    let (mut owner, mut generation) = login(&mobile, ALICE).await;
    let original_account = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
    let registration = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", ALICE);
    request.confirm("201 Created", original, ALICE).await;
    assert!(matches!(
        registration.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));

    if relogin {
        let canceled = mobile
            .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
            .await
            .unwrap();
        mobile.cancel_login(canceled.attempt_id);
        assert!(
            mobile
                .complete_login(canceled.attempt_id, PROJECT.into())
                .await
                .is_err()
        );
        assert_eq!(store.private_keys(), 1);
        assert!(
            AccountStore::load(accounts.as_ref()).unwrap()[0]
                .displaced_push_logins
                .is_empty()
        );
    }
    store.unavailable.store(true, Ordering::SeqCst);
    if relogin {
        let (next_owner, next_generation) = login(&mobile, ALICE).await;
        assert_eq!(next_owner, owner);
        assert_ne!(next_generation, generation);
        owner = next_owner;
        generation = next_generation;
        let saved = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
        assert_eq!(saved.displaced_push_logins.len(), 1);
        assert_ne!(saved.secret_key, original_account.secret_key);
        assert!(
            original_account
                .secret_key
                .ends_with(&saved.displaced_push_logins[0].login.to_string())
        );
    }
    mobile.logout(owner, generation).await.unwrap();
    assert!(mobile.session_snapshot().unwrap().is_empty());
    let saved = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
    assert!(saved.signed_out);
    assert_eq!(saved.displaced_push_logins.len(), 1 + usize::from(relogin));
    assert!(
        saved
            .displaced_push_logins
            .iter()
            .all(|pending| pending.owner == saved.context)
    );
    assert!(
        SecretStore::load(accounts.as_ref(), &saved.secret_key)
            .unwrap()
            .is_none()
    );
    assert_eq!(store.private_keys(), 1);
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );
    mobile.close();

    store.unavailable.store(false, Ordering::SeqCst);
    let reopened = open();
    reopened.restore().await.unwrap();
    assert!(AccountStore::load(accounts.as_ref()).unwrap().is_empty());
    assert_eq!(store.private_keys(), 0);
    let (owner, generation) = login(&reopened, ALICE).await;
    let registration = register(
        &reopened,
        &owner,
        generation,
        MobileApnsEnvironment::Sandbox,
    );
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", ALICE), original);
    request.respond("204 No Content", None).await;
    let request = server.next().await;
    let current = request.registration_id("PUT", ALICE);
    assert_ne!(current, original);
    request.confirm("201 Created", current, ALICE).await;
    assert!(matches!(
        registration.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));
}

/// При повторном открытии профиля выход ждёт старый PUT и отзывает тот же UUID.
#[tokio::test]
async fn closing_profile_fences_its_push_requests_after_reopen() {
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let login_store = Arc::new(LoginStorage::default());
    let old = mobile_with_auth(
        store.clone(),
        auth_for_project_with_storage(Some(server.url()), Some(PROJECT), login_store.clone()),
    );
    let (owner, generation) = login(&old, ALICE).await;
    let delayed = register(&old, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", ALICE);
    old.close();

    let opened = mobile_with_auth(
        store.clone(),
        auth_for_project_with_storage(Some(server.url()), Some(PROJECT), login_store),
    );
    opened.restore().await.unwrap();
    let session = opened.session_snapshot().unwrap().remove(0);
    assert_eq!(session.owner, owner);
    let exiting = opened.clone();
    let logout =
        tokio::spawn(async move { exiting.logout(session.owner, session.generation).await });
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );

    request.confirm("201 Created", original, ALICE).await;
    assert_eq!(
        delayed.await.unwrap(),
        Err(MobilePushRegistrationError::StaleSession)
    );
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", ALICE), original);
    request.respond("204 No Content", None).await;
    logout.await.unwrap().unwrap();
    assert_eq!(store.private_keys(), 0);
    assert!(opened.session_snapshot().unwrap().is_empty());
}

/// Смена проекта отзывает ключ прежнего входа и удаляет UUID с bearer именно этого проекта.
#[tokio::test]
async fn replacing_project_retires_old_push_with_original_credentials() {
    const NEXT_PROJECT: &str = "44444444-4444-4444-8444-444444444444";
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let mobile = mobile_with_auth(
        store.clone(),
        auth_for_project_replacement(server.url(), PROJECT, NEXT_PROJECT),
    );
    let (owner, generation) = login(&mobile, ALICE).await;
    let first = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    let initial_bearer = format!("{ALICE}-{PROJECT}");
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", &initial_bearer);
    request.confirm("201 Created", original, ALICE).await;
    assert!(matches!(
        first.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));

    let abandoned = mobile
        .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
        .await
        .unwrap();
    assert!(
        mobile
            .complete_login_with_generation(abandoned.attempt_id, "missing-project".into())
            .await
            .is_err()
    );
    mobile.cancel_login(abandoned.attempt_id);
    assert_eq!(store.private_keys(), 1);
    assert_eq!(mobile.session_snapshot().unwrap()[0].owner, owner);
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );

    let replacement = mobile
        .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
        .await
        .unwrap();
    let next = mobile
        .complete_login(replacement.attempt_id, NEXT_PROJECT.into())
        .await
        .unwrap();
    assert_eq!(next.project_id, NEXT_PROJECT);
    assert_eq!(store.private_keys(), 0);
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", &initial_bearer), original);
    request.respond("503 Service Unavailable", None).await;
    assert_eq!(
        register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox)
            .await
            .unwrap(),
        Err(MobilePushRegistrationError::StaleSession)
    );

    // Снятие не повторяется с bearer нового проекта. Оно остаётся за исходным владельцем.
    let generation = mobile.session_snapshot().unwrap()[0].generation;
    mobile.logout(next, generation).await.unwrap();
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );

    let (owner, generation) = login(&mobile, ALICE).await;
    let first = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", &initial_bearer), original);
    request.respond("204 No Content", None).await;
    let request = server.next().await;
    let current = request.registration_id("PUT", &initial_bearer);
    assert_ne!(current, original);
    request.confirm("201 Created", current, ALICE).await;
    assert!(matches!(
        first.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));
}

/// Часы позволяют истечь токену A между регистрацией и выбором проекта B.
struct PushClock(Instant, AtomicU64); // Начальный момент и прошедшие секунды.

impl Clock for PushClock {
    /// Возвращает момент, который тест сдвигает без ожидания истечения токена.
    fn now(&self) -> Instant {
        self.0 + Duration::from_secs(self.1.load(Ordering::SeqCst))
    }
}

/// Перед заменой проекта обновляется истёкший токен старой push-регистрации.
#[tokio::test]
async fn replacement_refreshes_expired_original_project_bearer() {
    assert_replacement_refreshes_original_bearer(false).await;
}

/// Обновляет токен и при отсутствии активных регистраций, когда есть ожидающий DELETE.
#[tokio::test]
async fn replacement_refreshes_expired_bearer_for_pending_only_project() {
    assert_replacement_refreshes_original_bearer(true).await;
}

/// Проверяет, что после истечения токена DELETE получает обновлённый bearer того же проекта.
async fn assert_replacement_refreshes_original_bearer(pending_only: bool) {
    const NEXT_PROJECT: &str = "44444444-4444-4444-8444-444444444444";
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let clock = Arc::new(PushClock(Instant::now(), AtomicU64::new(0)));
    let mobile = mobile_with_auth(
        store.clone(),
        auth_for_project_replacement_with_storage(
            server.url(),
            PROJECT,
            NEXT_PROJECT,
            Arc::new(LoginStorage::default()),
            Some(clock.clone()),
        ),
    );
    let (owner, generation) = login(&mobile, ALICE).await;
    let first = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", &format!("{ALICE}-{PROJECT}"));
    request.confirm("201 Created", original, ALICE).await;
    assert!(matches!(
        first.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));

    if pending_only {
        let denied = mobile.clone();
        let revoked_owner = owner.clone();
        let revoke = tokio::spawn(async move {
            denied
                .reconcile_push_registration(
                    revoked_owner,
                    generation,
                    APP.into(),
                    MobilePushDelivery::Denied,
                )
                .await
        });
        let request = server.next().await;
        assert_eq!(
            request.registration_id("DELETE", &format!("{ALICE}-{PROJECT}")),
            original
        );
        request.respond("503 Service Unavailable", None).await;
        assert_eq!(
            revoke.await.unwrap(),
            Ok(MobilePushRegistrationStatus::PermissionDenied)
        );
        assert_eq!(store.private_keys(), 0);
    }

    clock.1.store(3601, Ordering::SeqCst);
    let replacement = mobile
        .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
        .await
        .unwrap();
    let next = mobile
        .complete_login(replacement.attempt_id, NEXT_PROJECT.into())
        .await
        .unwrap();
    assert_eq!(next.project_id, NEXT_PROJECT);
    let request = server.next().await;
    assert_eq!(
        request.auth.as_deref(),
        Some(format!("Bearer refreshed-access-{ALICE}-{PROJECT}").as_str())
    );
    assert_eq!(
        request.path,
        format!("/api/workspace/v1/push_devices/{original}")
    );
    assert_eq!(request.method, "DELETE");
    request.respond("204 No Content", None).await;
    assert_eq!(store.private_keys(), 0);
}

/// Неудачная запись B сохраняет A. После успешной записи B перезапуск возобновляет отложенный отзыв.
#[tokio::test]
async fn replacement_persists_retirement_with_new_account_and_resumes_after_reopen() {
    const NEXT_PROJECT: &str = "44444444-4444-4444-8444-444444444444";
    let server = Server::start().await;
    let store = Arc::new(PushStore::default());
    let accounts = Arc::new(LoginStorage::default());
    let open = || {
        mobile_with_auth(
            store.clone(),
            auth_for_project_replacement_with_storage(
                server.url(),
                PROJECT,
                NEXT_PROJECT,
                accounts.clone(),
                None,
            ),
        )
    };
    let mobile = open();
    let (owner, generation) = login(&mobile, ALICE).await;
    let first = register(&mobile, &owner, generation, MobileApnsEnvironment::Sandbox);
    let initial_bearer = format!("{ALICE}-{PROJECT}");
    server.discovery(true).await;
    let request = server.next().await;
    let original = request.registration_id("PUT", &initial_bearer);
    request.confirm("201 Created", original, ALICE).await;
    assert!(matches!(
        first.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));

    let replacement = mobile
        .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
        .await
        .unwrap();
    accounts.fail_save.store(true, Ordering::SeqCst);
    assert!(
        mobile
            .complete_login(replacement.attempt_id, NEXT_PROJECT.into())
            .await
            .is_err()
    );
    accounts.fail_save.store(false, Ordering::SeqCst);
    let saved = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
    assert_eq!(saved.context.project_id, PROJECT);
    assert!(saved.displaced_push_logins.is_empty());
    assert_eq!(store.private_keys(), 1);
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );

    let replacement = mobile
        .begin_login("fixture".into(), ALICE.into(), "fixture".into(), None)
        .await
        .unwrap();
    store.unavailable.store(true, Ordering::SeqCst);
    mobile
        .complete_login(replacement.attempt_id, NEXT_PROJECT.into())
        .await
        .unwrap();
    let saved = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
    assert_eq!(saved.context.project_id, NEXT_PROJECT);
    assert_eq!(saved.displaced_push_logins.len(), 1);
    assert_eq!(saved.displaced_push_logins[0].owner.project_id, PROJECT);
    assert_eq!(store.private_keys(), 1);
    mobile.close();

    let still_unavailable = open();
    still_unavailable.restore().await.unwrap();
    let session = still_unavailable.session_snapshot().unwrap().remove(0);
    assert_eq!(session.owner.project_id, NEXT_PROJECT);
    still_unavailable
        .logout(session.owner, session.generation)
        .await
        .unwrap();
    assert!(still_unavailable.session_snapshot().unwrap().is_empty());
    let saved = AccountStore::load(accounts.as_ref()).unwrap().remove(0);
    assert!(saved.signed_out);
    assert_eq!(
        saved
            .displaced_push_logins
            .iter()
            .map(|pending| pending.owner.project_id.as_str())
            .collect::<Vec<_>>(),
        [PROJECT, NEXT_PROJECT],
    );
    still_unavailable.close();

    store.unavailable.store(false, Ordering::SeqCst);
    let reopened = open();
    reopened.restore().await.unwrap();
    assert!(AccountStore::load(accounts.as_ref()).unwrap().is_empty());
    assert_eq!(store.private_keys(), 0);
    assert!(
        timeout(Duration::from_millis(100), server.listener.accept())
            .await
            .is_err()
    );
    let (owner, generation) = login(&reopened, ALICE).await;
    let first = register(
        &reopened,
        &owner,
        generation,
        MobileApnsEnvironment::Sandbox,
    );
    server.discovery(true).await;
    let request = server.next().await;
    assert_eq!(request.registration_id("DELETE", &initial_bearer), original);
    request.respond("204 No Content", None).await;
    let request = server.next().await;
    let current = request.registration_id("PUT", &initial_bearer);
    assert_ne!(current, original);
    request.confirm("201 Created", current, ALICE).await;
    assert!(matches!(
        first.await.unwrap(),
        Ok(MobilePushRegistrationStatus::Registered { .. })
    ));
}
